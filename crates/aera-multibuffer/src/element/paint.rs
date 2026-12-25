use std::cell::Cell;

use gpui::{
    App, Bounds, ContentMask, Font, Pixels, SharedString, TextAlign, TextRun, Window, fill, point,
    px, size,
};

use crate::search::SearchMatch;

use super::helpers::{
    paint_expand_icon, paint_header_contents, shape_code_text, shape_header_lines,
    sticky_header_state,
};
use super::{
    CODE_LEFT_PADDING, CachedCode, CachedHeader, CachedLine, DiffLineKind, FileDiffStatus,
    GUTTER_WIDTH, MIN_THUMB_HEIGHT, MultiBufferElement, MultiBufferPrepaintState, PaintFileIconFn,
    QuoteHighlightRange, ResolvedDisplayLine, SCROLLBAR_PADDING_RIGHT, SCROLLBAR_WIDTH, Selection,
    ShapeCache, StickyHeaderCache, can_preview_excerpt, clamp_finite_f32, clamp_finite_f64,
};

#[derive(Clone, Copy)]
pub(super) struct RowGeometry {
    pub line_idx: usize,
    pub exact_top: Pixels,
    pub row_h: Pixels,
}

pub(super) struct PaintFrameContext<'a> {
    pub bounds: Bounds<Pixels>,
    pub content_clip_top: Pixels,
    pub line_h: Pixels,
    pub scroll_x_px: Pixels,
    pub selection: Option<Selection>,
    pub is_focused: bool,
    pub cursor_visible: bool,
    pub hovered_close_file: Option<&'a str>,
    pub hovered_preview_file: Option<&'a str>,
    pub hovered_expand_line: Option<usize>,
    pub search_matches: Option<&'a [SearchMatch]>,
    pub current_match: Option<usize>,
    pub quote_highlights: &'a [QuoteHighlightRange],
    pub file_icon_painter: Option<&'a PaintFileIconFn>,
    pub code_font: &'a Font,
    pub caret_painted_visible: Cell<bool>,
}

impl MultiBufferElement {
    pub(super) fn build_cached_line(
        &self,
        line_idx: usize,
        lex_state: &mut aera_syntax::LexerState,
        code_font: &Font,
        window: &mut Window,
    ) -> Option<CachedLine> {
        let theme = &self.theme;
        let resolved = self.display_map.resolve_display_line(line_idx)?;
        let cached = match resolved {
            ResolvedDisplayLine::Header {
                file_path,
                file_status,
                additions,
                deletions,
                is_collapsed,
                is_dirty,
            } => {
                let (title, stats) = shape_header_lines(
                    file_path,
                    file_status,
                    additions,
                    deletions,
                    code_font,
                    theme,
                    window,
                );

                *lex_state = aera_syntax::LexerState::Normal;
                CachedLine::Header(Box::new(CachedHeader {
                    file_path: file_path.to_string(),
                    bg: theme.bg_file_header.into(),
                    border: theme.border.into(),
                    is_collapsed,
                    is_dirty,
                    can_close: file_status == FileDiffStatus::Unmodified,
                    can_preview: can_preview_excerpt(file_path, file_status),
                    chevron_color: theme.fg_secondary.into(),
                    title,
                    stats,
                }))
            }

            ResolvedDisplayLine::FoldGap { .. } => {
                *lex_state = aera_syntax::LexerState::Normal;
                CachedLine::FoldGap {
                    border: theme.border.into(),
                }
            }

            ResolvedDisplayLine::InlineQuote { line_in_block, .. } => {
                let gutter_icon = if line_in_block == 0 {
                    let digits_run = TextRun {
                        len: 4,
                        font: code_font.clone(),
                        color: gpui::Hsla::from(theme.fg_muted),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let digits_ref = window.text_system().shape_line(
                        SharedString::from("0000"),
                        px(theme.gutter_font_size),
                        &[digits_run],
                        None,
                    );
                    let glyph = "❝";
                    let mut icon_font = window.text_style().font();
                    icon_font.weight = gpui::FontWeight::SEMIBOLD;
                    let icon_run = TextRun {
                        len: glyph.len(),
                        font: icon_font,
                        color: gpui::rgba(0xffc799ff).into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let icon_shaped = window.text_system().shape_line(
                        SharedString::from(glyph),
                        px(theme.gutter_font_size),
                        &[icon_run],
                        None,
                    );
                    let offset_x = (px(18.0) + digits_ref.width - icon_shaped.width).max(px(4.0));
                    Some(Box::new((icon_shaped, offset_x)))
                } else {
                    None
                };
                CachedLine::InlineQuote { gutter_icon }
            }

            ResolvedDisplayLine::Code {
                diff_kind,
                text,
                old_lineno,
                new_lineno,
                word_diff_ranges,
                language,
                expand_info,
            } => {
                let bg = match diff_kind {
                    DiffLineKind::Added => Some(theme.bg_line_added.into()),
                    DiffLineKind::Deleted => Some(theme.bg_line_deleted.into()),
                    _ => None,
                };
                let word_diff_bg = match diff_kind {
                    DiffLineKind::Added => Some(theme.bg_word_added.into()),
                    DiffLineKind::Deleted => Some(theme.bg_word_deleted.into()),
                    _ => None,
                };
                let indicator = match diff_kind {
                    DiffLineKind::Added => Some(theme.fg_added.into()),
                    DiffLineKind::Deleted => Some(theme.fg_deleted.into()),
                    _ => None,
                };

                let lineno = match diff_kind {
                    DiffLineKind::Added => new_lineno,
                    DiffLineKind::Deleted => old_lineno,
                    _ => new_lineno.or(old_lineno),
                };

                let gutter = if let Some(num) = lineno {
                    format!("{num:>4} ")
                } else {
                    "     ".to_string()
                };

                let gutter_color = match diff_kind {
                    DiffLineKind::Added => theme.fg_added,
                    DiffLineKind::Deleted => theme.fg_deleted,
                    _ => theme.fg_muted,
                };

                let gutter_run = TextRun {
                    len: gutter.len(),
                    font: code_font.clone(),
                    color: gutter_color.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let gutter_shaped = window.text_system().shape_line(
                    SharedString::from(gutter),
                    px(theme.gutter_font_size),
                    &[gutter_run],
                    None,
                );

                let start_lex_state = *lex_state;
                let (text_shaped, next_lex_state) =
                    shape_code_text(text, language, start_lex_state, code_font, theme, window);
                let end_lex_state = if matches!(diff_kind, DiffLineKind::Deleted) {
                    start_lex_state
                } else {
                    next_lex_state
                };
                *lex_state = end_lex_state;
                let word_diff_rects = if word_diff_bg.is_some() && !word_diff_ranges.is_empty() {
                    let rects: Box<[(Pixels, Pixels)]> = word_diff_ranges
                        .iter()
                        .filter(|r| r.start < r.end && r.end <= text.len())
                        .map(|r| {
                            (
                                text_shaped.x_for_index(r.start),
                                text_shaped.x_for_index(r.end),
                            )
                        })
                        .collect();
                    if rects.is_empty() { None } else { Some(rects) }
                } else {
                    None
                };

                CachedLine::Code(Box::new(CachedCode {
                    bg,
                    word_diff_bg,
                    word_diff_rects,
                    indicator,
                    gutter: Some(gutter_shaped),
                    text: text_shaped,
                    expand_info,
                    start_lex_state,
                    end_lex_state,
                }))
            }
        };
        Some(cached)
    }

    pub(super) fn paint_code_line_body(
        &self,
        row: RowGeometry,
        code: &CachedCode,
        ctx: &PaintFrameContext<'_>,
        max_visible_code_w: &mut f64,
        window: &mut Window,
        cx: &mut App,
    ) {
        let line_idx = row.line_idx;
        let exact_top = row.exact_top;
        let row_bounds = Bounds::new(
            point(ctx.bounds.origin.x, exact_top),
            size(ctx.bounds.size.width, row.row_h),
        );
        let CachedCode {
            bg,
            word_diff_bg,
            word_diff_rects,
            text,
            ..
        } = code;

        let theme = &self.theme;
        let line_h = ctx.line_h;
        *max_visible_code_w = (*max_visible_code_w).max(f64::from(f32::from(text.width)));

        let gutter_edge_x = row_bounds.origin.x + px(GUTTER_WIDTH + 2.0);
        if let Some(bg_color) = bg {
            let code_bg_bounds = Bounds::new(
                point(gutter_edge_x, exact_top),
                size(
                    (row_bounds.size.width - px(GUTTER_WIDTH + 2.0)).max(px(0.0)),
                    row.row_h,
                ),
            );
            window.paint_quad(fill(code_bg_bounds, *bg_color));
        }
        let text_origin_x =
            row_bounds.origin.x + px(GUTTER_WIDTH + CODE_LEFT_PADDING) - ctx.scroll_x_px;
        if ctx.is_focused
            && let Some(sel) = ctx.selection
            && sel.is_empty()
            && sel.head.row == line_idx
        {
            let code_w = (row_bounds.origin.x + row_bounds.size.width - gutter_edge_x).max(px(0.0));
            let cur_line_bounds =
                Bounds::new(point(gutter_edge_x, exact_top), size(code_w, line_h));
            window.paint_quad(fill(cur_line_bounds, gpui::hsla(0.0, 0.0, 1.0, 0.05)));
        }
        if let Some(word_bg) = word_diff_bg
            && let Some(rects) = word_diff_rects.as_deref()
        {
            let pad = px(2.0);
            let max_x = row_bounds.origin.x + row_bounds.size.width;
            let highlight_y = exact_top + px(2.0);
            let highlight_h = (line_h - px(4.0)).max(px(1.0));
            for &(start_x, end_x) in rects {
                let raw_start = text_origin_x + start_x - pad;
                let raw_end = text_origin_x + end_x + pad;
                let raw_end = raw_end.max(raw_start + px(4.0) + pad * 2.0);
                let clamped_start = raw_start.max(gutter_edge_x).min(max_x);
                let clamped_end = raw_end.max(gutter_edge_x).min(max_x);
                if clamped_end > clamped_start {
                    let mut quad = fill(
                        Bounds::new(
                            point(clamped_start, highlight_y),
                            size(clamped_end - clamped_start, highlight_h),
                        ),
                        *word_bg,
                    );
                    quad.corner_radii = (3.0).into();
                    window.paint_quad(quad);
                }
            }
        }
        if let Some(sel) = ctx.selection
            && !sel.is_empty()
        {
            let (start, end) = sel.range();
            if line_idx >= start.row && line_idx <= end.row {
                let x_start = if line_idx == start.row {
                    text_origin_x + text.x_for_index(start.col)
                } else {
                    text_origin_x
                };
                let x_end = if line_idx == end.row {
                    text_origin_x + text.x_for_index(end.col)
                } else {
                    text_origin_x + text.width + px(6.0)
                };
                let max_x = row_bounds.origin.x + row_bounds.size.width;
                let clamped_start = x_start.max(gutter_edge_x).min(max_x);
                let clamped_end = x_end.max(gutter_edge_x).min(max_x);
                if clamped_end > clamped_start {
                    let sel_bounds = Bounds::new(
                        point(clamped_start, exact_top),
                        size(clamped_end - clamped_start, line_h),
                    );
                    window.paint_quad(fill(sel_bounds, theme.selection_bg));
                }
            }
        }
        if !ctx.quote_highlights.is_empty()
            && let Some((ex_idx, code_off)) =
                self.display_map.code_anchor_for_display_line(line_idx)
        {
            let max_x = row_bounds.origin.x + row_bounds.size.width;
            for qh in ctx.quote_highlights {
                let after_start = ex_idx > qh.start_excerpt_index
                    || (ex_idx == qh.start_excerpt_index && code_off >= qh.start_code_offset);
                let before_end = ex_idx < qh.end_excerpt_index
                    || (ex_idx == qh.end_excerpt_index && code_off <= qh.end_code_offset);
                if !after_start || !before_end {
                    continue;
                }
                let is_start_line =
                    ex_idx == qh.start_excerpt_index && code_off == qh.start_code_offset;
                let is_end_line = ex_idx == qh.end_excerpt_index && code_off == qh.end_code_offset;
                let sx = if is_start_line {
                    text_origin_x + text.x_for_index(qh.start_col)
                } else {
                    text_origin_x
                };
                let mut ex = if is_end_line {
                    text_origin_x + text.x_for_index(qh.end_col)
                } else {
                    text_origin_x + text.width + px(6.0)
                };
                if text.width <= px(0.0) && (is_start_line || is_end_line) && ex <= sx {
                    ex = sx + px(6.0);
                }
                let cs = sx.max(gutter_edge_x).min(max_x);
                let ce = ex.max(gutter_edge_x).min(max_x);
                if ce > cs {
                    let q_bounds = Bounds::new(point(cs, exact_top), size(ce - cs, line_h));
                    window.paint_quad(fill(q_bounds, gpui::rgba(0xffc79936)));
                    let ul_bounds = Bounds::new(
                        point(cs, exact_top + line_h - px(1.5)),
                        size(ce - cs, px(1.5)),
                    );
                    window.paint_quad(fill(ul_bounds, gpui::rgba(0xffc799b8)));
                }
            }
        }
        if let Some(matches) = ctx.search_matches {
            let start_m = matches.partition_point(|m| m.row < line_idx);
            let max_x = row_bounds.origin.x + row_bounds.size.width;
            for (offset, m) in matches[start_m..].iter().enumerate() {
                if m.row != line_idx {
                    break;
                }
                let is_cur = ctx.current_match == Some(start_m + offset);
                let sx = (text_origin_x + text.x_for_index(m.start_col))
                    .max(gutter_edge_x)
                    .min(max_x);
                let ex = (text_origin_x + text.x_for_index(m.end_col))
                    .max(gutter_edge_x)
                    .min(max_x);
                if ex > sx {
                    let bg = if is_cur {
                        gpui::hsla(0.08, 0.95, 0.65, 0.45)
                    } else {
                        gpui::hsla(0.12, 0.90, 0.60, 0.25)
                    };
                    let mut quad = fill(
                        Bounds::new(
                            point(sx - px(1.0), exact_top + px(1.0)),
                            size((ex - sx) + px(2.0), (line_h - px(2.0)).max(px(1.0))),
                        ),
                        bg,
                    );
                    quad.corner_radii = (3.0).into();
                    if is_cur {
                        quad.border_widths = gpui::Edges::all(px(1.0));
                        quad.border_color = gpui::hsla(0.08, 0.95, 0.72, 0.85);
                    }
                    window.paint_quad(quad);
                }
            }
        }
        let _ = text.paint(
            point(text_origin_x, exact_top),
            line_h,
            TextAlign::Left,
            None,
            window,
            cx,
        );
        if ctx.is_focused
            && let Some(sel) = ctx.selection
            && sel.head.row == line_idx
        {
            let cursor_x = text_origin_x + text.x_for_index(sel.head.col);
            let cursor_h = (line_h - px(4.0)).max(px(1.0));
            let cursor_bounds = Bounds::new(
                point(cursor_x, exact_top + px(2.0)),
                size(px(2.0), cursor_h),
            );
            let mask = window.content_mask().bounds;
            let mask_valid = f32::from(mask.origin.x).is_finite()
                && f32::from(mask.origin.y).is_finite()
                && f32::from(mask.size.width).is_finite()
                && f32::from(mask.size.height).is_finite()
                && mask.size.width > px(0.0)
                && mask.size.height > px(0.0);
            let bounds_valid = f32::from(ctx.bounds.origin.x).is_finite()
                && f32::from(ctx.bounds.origin.y).is_finite()
                && f32::from(ctx.bounds.size.width).is_finite()
                && f32::from(ctx.bounds.size.height).is_finite()
                && ctx.bounds.size.width > px(0.0)
                && ctx.bounds.size.height > px(0.0);
            let cursor_valid = f32::from(cursor_bounds.origin.x).is_finite()
                && f32::from(cursor_bounds.origin.y).is_finite()
                && f32::from(cursor_bounds.size.width).is_finite()
                && f32::from(cursor_bounds.size.height).is_finite()
                && cursor_bounds.size.width > px(0.0)
                && cursor_bounds.size.height > px(0.0);
            let clip_left = gutter_edge_x.max(mask.left());
            let clip_right = ctx.bounds.right().min(mask.right());
            let clip_top = ctx.content_clip_top.max(mask.top());
            let clip_bottom = ctx.bounds.bottom().min(mask.bottom());
            let in_view = mask_valid
                && bounds_valid
                && cursor_valid
                && cursor_x >= gutter_edge_x
                && clip_left < clip_right
                && clip_top < clip_bottom
                && cursor_bounds.right() > clip_left
                && cursor_bounds.left() < clip_right
                && cursor_bounds.bottom() > clip_top
                && cursor_bounds.top() < clip_bottom;
            if in_view {
                ctx.caret_painted_visible.set(true);
            }
            if ctx.cursor_visible && cursor_x >= gutter_edge_x {
                let mut cursor_quad = fill(cursor_bounds, theme.cursor);
                cursor_quad.corner_radii = gpui::Corners::all(px(1.0));
                window.paint_quad(cursor_quad);
            }
        }
    }

    pub(super) fn paint_visible_headers_and_gutter_bgs(
        &self,
        visible_rows: &[RowGeometry],
        cache_ref: &ShapeCache,
        version: u64,
        ctx: &PaintFrameContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let mut pending_bg: Option<(gpui::Hsla, Pixels, Pixels)> = None;
        let origin_x = ctx.bounds.origin.x;
        let gutter_w = px(GUTTER_WIDTH + 2.0);

        let flush_bg = |pending: &mut Option<(gpui::Hsla, Pixels, Pixels)>, window: &mut Window| {
            if let Some((color, top, bottom)) = pending.take()
                && bottom > top
            {
                let bounds = Bounds::new(point(origin_x, top), size(gutter_w, bottom - top));
                window.paint_quad(fill(bounds, color));
            }
        };

        for &row in visible_rows {
            let Some(cached) = cache_ref.get(row.line_idx, version) else {
                flush_bg(&mut pending_bg, window);
                continue;
            };
            match cached {
                CachedLine::Header(header) => {
                    flush_bg(&mut pending_bg, window);
                    let row_bounds = Bounds::new(
                        point(origin_x, row.exact_top),
                        size(ctx.bounds.size.width, row.row_h),
                    );
                    window.paint_quad(fill(row_bounds, header.bg));
                    let is_close_hovered = header.can_close
                        && ctx.hovered_close_file == Some(header.file_path.as_str());
                    let is_preview_hovered = header.can_preview
                        && ctx.hovered_preview_file == Some(header.file_path.as_str());
                    paint_header_contents(
                        origin_x,
                        row.exact_top,
                        ctx.bounds.size.width,
                        row.row_h,
                        &header.file_path,
                        header.is_collapsed,
                        header.is_dirty,
                        header.can_close,
                        is_close_hovered,
                        header.can_preview,
                        is_preview_hovered,
                        header.chevron_color,
                        1.0,
                        &header.title,
                        header.stats.as_ref(),
                        ctx.code_font,
                        &self.theme,
                        ctx.file_icon_painter,
                        window,
                        cx,
                    );
                }
                CachedLine::FoldGap { border } => {
                    flush_bg(&mut pending_bg, window);
                    let sep_y = row.exact_top + (ctx.line_h * 0.5).floor();
                    let sep_bounds =
                        Bounds::new(point(origin_x, sep_y), size(ctx.bounds.size.width, px(1.0)));
                    window.paint_quad(fill(sep_bounds, *border));
                }
                CachedLine::InlineQuote { .. } => {
                    flush_bg(&mut pending_bg, window);
                }
                CachedLine::Code(code) => {
                    let row_bottom = row.exact_top + row.row_h;
                    let extend = match (code.bg, pending_bg) {
                        (Some(c), Some((pc, _, pb))) => {
                            pc == c && (pb - row.exact_top).abs() < px(0.5)
                        }
                        _ => false,
                    };
                    if extend {
                        if let Some((_, _, pb)) = &mut pending_bg {
                            *pb = row_bottom;
                        }
                    } else {
                        flush_bg(&mut pending_bg, window);
                        pending_bg = code.bg.map(|c| (c, row.exact_top, row_bottom));
                    }
                }
            }
        }
        flush_bg(&mut pending_bg, window);
    }

    pub(super) fn paint_visible_gutter_foreground(
        &self,
        visible_rows: &[RowGeometry],
        cache_ref: &ShapeCache,
        version: u64,
        ctx: &PaintFrameContext<'_>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let origin_x = ctx.bounds.origin.x;
        let ind_w = px(3.0);
        let mut pending_ind: Option<(gpui::Hsla, Pixels, Pixels)> = None;

        let flush_ind = |pending: &mut Option<(gpui::Hsla, Pixels, Pixels)>,
                         window: &mut Window| {
            if let Some((color, top, bottom)) = pending.take()
                && bottom > top
            {
                let bounds = Bounds::new(point(origin_x, top), size(ind_w, bottom - top));
                window.paint_quad(fill(bounds, color));
            }
        };

        for &row in visible_rows {
            let Some(CachedLine::Code(code)) = cache_ref.get(row.line_idx, version) else {
                flush_ind(&mut pending_ind, window);
                continue;
            };
            let row_bottom = row.exact_top + row.row_h;
            let extend = match (code.indicator, pending_ind) {
                (Some(c), Some((pc, _, pb))) => pc == c && (pb - row.exact_top).abs() < px(0.5),
                _ => false,
            };
            if extend {
                if let Some((_, _, pb)) = &mut pending_ind {
                    *pb = row_bottom;
                }
            } else {
                flush_ind(&mut pending_ind, window);
                pending_ind = code.indicator.map(|c| (c, row.exact_top, row_bottom));
            }
        }
        flush_ind(&mut pending_ind, window);

        let theme = &self.theme;
        let line_h = ctx.line_h;
        for &row in visible_rows {
            let Some(cached) = cache_ref.get(row.line_idx, version) else {
                continue;
            };
            match cached {
                CachedLine::InlineQuote { gutter_icon } => {
                    if let Some(icon) = gutter_icon.as_deref() {
                        let (icon_shaped, offset_x) = icon;
                        let _ = icon_shaped.paint(
                            point(origin_x + *offset_x, row.exact_top),
                            line_h,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
                CachedLine::Code(code) => {
                    if let Some(exp) = code.expand_info {
                        let is_hovered = ctx.hovered_expand_line == Some(row.line_idx);
                        let pill_size = px(16.0);
                        let pill_x = origin_x + px(3.5);
                        if is_hovered {
                            let pill_y = row.exact_top + (line_h - pill_size) * 0.5;
                            let mut pill_bg: gpui::Hsla = theme.fg_muted.into();
                            pill_bg.a = 0.14;
                            let mut pill_border: gpui::Hsla = theme.fg_muted.into();
                            pill_border.a = 0.25;
                            let mut pill = fill(
                                Bounds::new(point(pill_x, pill_y), size(pill_size, pill_size)),
                                pill_bg,
                            );
                            pill.corner_radii = (4.0).into();
                            pill.border_widths = gpui::Edges::all(px(0.5));
                            pill.border_color = pill_border;
                            window.paint_quad(pill);
                        }
                        let icon_color: gpui::Hsla = if is_hovered {
                            theme.fg_primary.into()
                        } else {
                            let mut c: gpui::Hsla = theme.fg_muted.into();
                            c.a *= 0.78;
                            c
                        };
                        let icon_center =
                            point(pill_x + pill_size * 0.5, row.exact_top + line_h * 0.5);
                        paint_expand_icon(icon_center, exp.direction, icon_color, window);
                    }
                    if let Some(gutter_shaped) = &code.gutter {
                        let _ = gutter_shaped.paint(
                            point(origin_x + px(20.0), row.exact_top),
                            line_h,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
                CachedLine::Header(_) | CachedLine::FoldGap { .. } => {}
            }
        }
    }

    pub(super) fn paint_inline_slots(
        &self,
        bounds: Bounds<Pixels>,
        prepaint_state: &mut MultiBufferPrepaintState,
        current_scroll: f64,
        window: &mut Window,
        cx: &mut App,
    ) {
        if prepaint_state.slots.is_empty() {
            return;
        }
        let header_height = self.theme.header_height();
        let slot_clip_bounds = if let Some((_, sticky_offset_y)) = sticky_header_state(
            &self.display_map,
            current_scroll,
            self.theme.line_height,
            header_height,
        ) {
            let clip_top = (sticky_offset_y + header_height).max(0.0);
            let next_h = (f32::from(bounds.size.height) - clip_top).max(0.0);
            Bounds::new(
                point(bounds.origin.x, bounds.origin.y + px(clip_top)),
                size(bounds.size.width, px(next_h)),
            )
        } else {
            bounds
        };
        window.with_content_mask(
            Some(ContentMask {
                bounds: slot_clip_bounds,
            }),
            |window| {
                for slot in &mut prepaint_state.slots {
                    slot.element.paint(window, cx);
                }
            },
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_sticky_header(
        &self,
        bounds: Bounds<Pixels>,
        current_scroll: f64,
        version: u64,
        ctx: &PaintFrameContext<'_>,
        cache_ref: &mut ShapeCache,
        window: &mut Window,
        cx: &mut App,
    ) {
        let theme = &self.theme;
        let header_height = theme.header_height();
        let Some((file_idx, sticky_offset_y)) = sticky_header_state(
            &self.display_map,
            current_scroll,
            theme.line_height,
            header_height,
        ) else {
            return;
        };
        let excerpt = &self.display_map.multi_buffer.excerpts[file_idx];
        let header_h = px(header_height);
        let header_origin_y = bounds.origin.y + px(sticky_offset_y);
        let header_bounds = Bounds::new(
            point(bounds.origin.x, header_origin_y),
            size(bounds.size.width, header_h),
        );

        window.paint_quad(fill(header_bounds, theme.bg_file_header));

        let need_reshape = match &cache_ref.sticky_cache {
            Some(sticky) => {
                sticky.version != version
                    || sticky.excerpt_idx != file_idx
                    || sticky.is_collapsed != excerpt.is_collapsed
                    || sticky.file_path != excerpt.file_path
            }
            None => true,
        };

        if need_reshape {
            let buf = self.display_map.multi_buffer.buffer(excerpt.buffer_id);
            let adds = buf.map_or(0, |b| b.total_additions);
            let dels = buf.map_or(0, |b| b.total_deletions);
            let is_dirty = buf.is_some_and(|b| b.is_dirty);
            let (title, stats) = shape_header_lines(
                &excerpt.file_path,
                excerpt.file_status,
                adds,
                dels,
                ctx.code_font,
                theme,
                window,
            );
            cache_ref.sticky_cache = Some(StickyHeaderCache {
                version,
                excerpt_idx: file_idx,
                file_path: excerpt.file_path.clone(),
                is_collapsed: excerpt.is_collapsed,
                is_dirty,
                can_close: excerpt.file_status == FileDiffStatus::Unmodified,
                can_preview: can_preview_excerpt(&excerpt.file_path, excerpt.file_status),
                title,
                stats,
            });
        }

        if let Some(ref sticky) = cache_ref.sticky_cache {
            let text_alpha =
                clamp_finite_f32(1.0 + sticky_offset_y / (header_height * 0.45), 0.0, 1.0);
            let is_close_hovered =
                sticky.can_close && ctx.hovered_close_file == Some(sticky.file_path.as_ref());
            let is_preview_hovered =
                sticky.can_preview && ctx.hovered_preview_file == Some(sticky.file_path.as_ref());
            paint_header_contents(
                bounds.origin.x,
                header_origin_y,
                bounds.size.width,
                header_h,
                &sticky.file_path,
                sticky.is_collapsed,
                sticky.is_dirty,
                sticky.can_close,
                is_close_hovered,
                sticky.can_preview,
                is_preview_hovered,
                theme.fg_secondary.into(),
                text_alpha,
                &sticky.title,
                sticky.stats.as_ref(),
                ctx.code_font,
                theme,
                ctx.file_icon_painter,
                window,
                cx,
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_scrollbars(
        &self,
        bounds: Bounds<Pixels>,
        current_scroll: f64,
        current_scroll_x: f64,
        scrollbar_opacity: f32,
        scrollbar_x_opacity: f32,
        code_viewport_w: f64,
        window: &mut Window,
        cx: &App,
    ) {
        if !(scrollbar_opacity > 0.001 || scrollbar_x_opacity > 0.001) {
            return;
        }
        let total_content_h = self
            .display_map
            .total_height(self.theme.line_height, self.theme.header_height());
        let viewport_h = f64::from(f32::from(bounds.size.height));

        if scrollbar_opacity > 0.001
            && total_content_h.is_finite()
            && viewport_h.is_finite()
            && viewport_h > 0.0
            && total_content_h > viewport_h
        {
            let min_thumb_h = f64::from(MIN_THUMB_HEIGHT).min(viewport_h);
            let thumb_h = clamp_finite_f64(
                (viewport_h / total_content_h) * viewport_h,
                min_thumb_h,
                viewport_h,
            );
            let track_travel = (viewport_h - thumb_h).max(1.0);
            let max_scroll_f = (total_content_h - viewport_h).max(1.0);
            let progress = clamp_finite_f64(current_scroll / max_scroll_f, 0.0, 1.0);
            let thumb_top = f64::from(f32::from(bounds.origin.y)) + progress * track_travel;

            let track_x =
                bounds.origin.x + bounds.size.width - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);

            let thumb_bounds = Bounds::new(
                point(track_x, px(thumb_top as f32)),
                size(px(SCROLLBAR_WIDTH), px(thumb_h as f32)),
            );

            let view_read = self.view.read(cx);
            let thumb_alpha = if view_read.is_dragging_scrollbar {
                0.65
            } else if view_read.is_hovering_scrollbar {
                0.50
            } else {
                0.30
            } * scrollbar_opacity;

            let mut thumb_quad = fill(thumb_bounds, gpui::hsla(0.0, 0.0, 0.75, thumb_alpha));
            thumb_quad.corner_radii = (3.0).into();
            window.paint_quad(thumb_quad);
        }

        let max_code_w = self.view.read(cx).max_code_width;
        let max_x = if max_code_w.is_finite() {
            (max_code_w - code_viewport_w).max(0.0)
        } else {
            0.0
        };
        if scrollbar_x_opacity > 0.001 && max_x > 0.0 && f32::from(bounds.size.width).is_finite() {
            let track_left = f64::from(f32::from(bounds.origin.x)) + f64::from(GUTTER_WIDTH);
            let track_w = (f64::from(f32::from(bounds.size.width))
                - f64::from(GUTTER_WIDTH)
                - f64::from(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT * 2.0))
            .max(1.0);
            let total_w = max_code_w.max(code_viewport_w + 1.0);
            let min_thumb_w = f64::from(MIN_THUMB_HEIGHT).min(track_w);
            let thumb_w =
                clamp_finite_f64((code_viewport_w / total_w) * track_w, min_thumb_w, track_w);
            let travel_x = (track_w - thumb_w).max(1.0);
            let progress_x = clamp_finite_f64(current_scroll_x / max_x, 0.0, 1.0);
            let thumb_left = track_left + progress_x * travel_x;
            let track_y = bounds.origin.y + bounds.size.height
                - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);

            let thumb_bounds = Bounds::new(
                point(px(thumb_left as f32), track_y),
                size(px(thumb_w as f32), px(SCROLLBAR_WIDTH)),
            );
            let mut thumb_quad = fill(
                thumb_bounds,
                gpui::hsla(0.0, 0.0, 0.75, 0.30 * scrollbar_x_opacity),
            );
            thumb_quad.corner_radii = (3.0).into();
            window.paint_quad(thumb_quad);
        }
    }
}
