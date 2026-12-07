use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;

use gpui::{
    App, Bounds, DecorationRun, Element, ElementId, GlobalElementId, Half, HighlightStyle, Hsla,
    InspectorElementId, LayoutId, LineLayout, Pixels, Point, SharedString, StrikethroughStyle,
    StyledText, TextAlign, TextLayout, TextRun, TextStyle, UnderlineStyle, Window, WrapBoundary,
    fill, point, px, size, underline_y_offset,
};
use smallvec::SmallVec;

use crate::chat_search::ChatSearchResults;
use crate::markdown::{MarkdownLink, build_table_layout, parse_markdown_inline_plain};
use crate::model::{BlockKind, ChatBlockItem};
use crate::theme::ChatTheme;

pub type HighlightRun = (Range<usize>, HighlightStyle);
pub type SharedHighlights = Rc<[HighlightRun]>;
pub type SharedLinks = Rc<[MarkdownLink]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextAnchor {
    pub item_id: u64,
    pub offset: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChatSelection {
    pub anchor: TextAnchor,
    pub focus: TextAnchor,
}

#[derive(Clone)]
pub struct RenderedTextBlock {
    pub item_id: u64,
    pub idx: usize,
    pub base_offset: usize,
    pub plain: SharedString,
    pub bounds: Bounds<Pixels>,
    pub layout: TextLayout,
    pub links: SharedLinks,
}

impl std::fmt::Debug for RenderedTextBlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RenderedTextBlock")
            .field("item_id", &self.item_id)
            .field("idx", &self.idx)
            .field("bounds", &self.bounds)
            .field("links", &self.links)
            .finish_non_exhaustive()
    }
}

pub struct SelectableText {
    inner: StyledText,
    highlights: Option<SharedHighlights>,
    item_id: u64,
    item_idx: usize,
    base_offset: usize,
    plain: SharedString,
    links: SharedLinks,
    sel_range: Option<Range<usize>>,
    quote_ranges: Vec<Range<usize>>,
    search_results: Option<ChatSearchResults>,
    registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
}

impl std::fmt::Debug for SelectableText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectableText")
            .field("item_id", &self.item_id)
            .field("item_idx", &self.item_idx)
            .field("base_offset", &self.base_offset)
            .field("links", &self.links)
            .field("sel_range", &self.sel_range)
            .field("quote_ranges", &self.quote_ranges)
            .finish_non_exhaustive()
    }
}

impl SelectableText {
    pub fn new(
        inner: StyledText,
        item_id: u64,
        item_idx: usize,
        plain: SharedString,
        links: SharedLinks,
        sel_range: Option<Range<usize>>,
        registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
    ) -> Self {
        Self {
            inner,
            highlights: None,
            item_id,
            item_idx,
            base_offset: 0,
            plain,
            links,
            sel_range,
            quote_ranges: Vec::new(),
            search_results: None,
            registry,
        }
    }

    pub fn with_highlights(mut self, highlights: SharedHighlights) -> Self {
        self.highlights = Some(highlights);
        self
    }

    pub fn with_base_offset(mut self, base_offset: usize) -> Self {
        self.base_offset = base_offset;
        self
    }

    pub fn with_quote_ranges(mut self, quote_ranges: Vec<Range<usize>>) -> Self {
        self.quote_ranges = quote_ranges;
        self
    }

    pub fn with_search_results(mut self, search_results: Option<ChatSearchResults>) -> Self {
        self.search_results = search_results;
        self
    }
}

fn compute_text_runs(
    text: &str,
    default_style: &TextStyle,
    highlights: &[HighlightRun],
) -> Vec<TextRun> {
    let mut runs = Vec::with_capacity(highlights.len() * 2 + 1);
    let mut ix = 0usize;
    for (range, highlight) in highlights {
        if range.start >= text.len() {
            break;
        }
        let start = range.start.max(ix);
        let end = range.end.min(text.len());
        if ix < start {
            debug_assert!(text.is_char_boundary(start));
            runs.push(default_style.clone().to_run(start - ix));
        }
        if start < end {
            debug_assert!(text.is_char_boundary(start));
            debug_assert!(text.is_char_boundary(end));
            runs.push(
                default_style
                    .clone()
                    .highlight(*highlight)
                    .to_run(end - start),
            );
            ix = end;
        }
    }
    if ix < text.len() {
        runs.push(default_style.to_run(text.len() - ix));
    }
    runs
}

#[inline]
fn decoration_from_text_style(
    text_style: &TextStyle,
    highlight: Option<&HighlightStyle>,
    len: u32,
) -> DecorationRun {
    let mut color = text_style.color;
    let mut background_color = text_style.background_color;
    let mut underline = text_style.underline;
    let mut strikethrough = text_style.strikethrough;
    if let Some(hl) = highlight {
        if let Some(c) = hl.color {
            color = color.blend(c);
        }
        if let Some(factor) = hl.fade_out {
            color.fade_out(factor);
        }
        if let Some(bg) = hl.background_color {
            background_color = Some(bg);
        }
        if let Some(u) = hl.underline {
            underline = Some(u);
        }
        if let Some(s) = hl.strikethrough {
            strikethrough = Some(s);
        }
    }
    DecorationRun {
        len,
        color,
        background_color,
        underline,
        strikethrough,
    }
}

#[inline]
fn push_coalesced_decoration(out: &mut SmallVec<[DecorationRun; 8]>, next: DecorationRun) {
    if next.len == 0 {
        return;
    }
    if let Some(last) = out.last_mut()
        && last.color == next.color
        && last.underline == next.underline
        && last.strikethrough == next.strikethrough
        && last.background_color == next.background_color
    {
        last.len += next.len;
    } else {
        out.push(next);
    }
}

fn build_line_decorations(
    line_start: usize,
    line_len: usize,
    text_style: &TextStyle,
    highlights: &[HighlightRun],
    hl_ix: &mut usize,
    out: &mut SmallVec<[DecorationRun; 8]>,
) {
    out.clear();
    if line_len == 0 {
        return;
    }
    let line_end = line_start + line_len;
    while *hl_ix < highlights.len() && highlights[*hl_ix].0.end <= line_start {
        *hl_ix += 1;
    }
    if *hl_ix >= highlights.len() || highlights[*hl_ix].0.start >= line_end {
        out.push(decoration_from_text_style(
            text_style,
            None,
            line_len as u32,
        ));
        return;
    }

    let mut pos = line_start;
    let mut j = *hl_ix;
    while pos < line_end {
        while j < highlights.len() && highlights[j].0.end <= pos {
            j += 1;
        }
        if j >= highlights.len() || highlights[j].0.start >= line_end {
            push_coalesced_decoration(
                out,
                decoration_from_text_style(text_style, None, (line_end - pos) as u32),
            );
            break;
        }
        let (ref range, ref style) = highlights[j];
        if range.start > pos {
            let gap_end = range.start.min(line_end);
            push_coalesced_decoration(
                out,
                decoration_from_text_style(text_style, None, (gap_end - pos) as u32),
            );
            pos = gap_end;
        } else {
            let seg_end = range.end.min(line_end);
            if seg_end > pos {
                push_coalesced_decoration(
                    out,
                    decoration_from_text_style(text_style, Some(style), (seg_end - pos) as u32),
                );
                pos = seg_end;
            }
            if range.end <= line_end {
                j += 1;
            }
        }
    }
    *hl_ix = j;
}

fn aligned_origin_x(
    origin: Point<Pixels>,
    align_width: Pixels,
    last_glyph_x: Pixels,
    align: TextAlign,
    layout: &LineLayout,
    wrap_boundary: Option<&&WrapBoundary>,
) -> Pixels {
    let end_of_line = wrap_boundary
        .and_then(|wb| {
            layout
                .runs
                .get(wb.run_ix)
                .and_then(|run| run.glyphs.get(wb.glyph_ix))
        })
        .map_or(layout.width, |glyph| glyph.position.x);

    let line_width = end_of_line - last_glyph_x;

    match align {
        TextAlign::Left => origin.x,
        TextAlign::Center => (origin.x * 2.0 + align_width - line_width) / 2.0,
        TextAlign::Right => origin.x + align_width - line_width,
    }
}

#[allow(clippy::too_many_arguments)]
fn advance_decoration_for_glyph(
    glyph_index: usize,
    layout_len: usize,
    origin_x: Pixels,
    glyph_origin: Point<Pixels>,
    u_y_off: Pixels,
    strike_y_off: Pixels,
    decorations: &[DecorationRun],
    dec_ix: &mut usize,
    run_end: &mut usize,
    color: &mut Hsla,
    current_underline: &mut Option<(Point<Pixels>, UnderlineStyle)>,
    current_strikethrough: &mut Option<(Point<Pixels>, StrikethroughStyle)>,
) -> (
    Option<(Point<Pixels>, UnderlineStyle)>,
    Option<(Point<Pixels>, StrikethroughStyle)>,
) {
    let mut finished_underline = None;
    let mut finished_strikethrough = None;
    if glyph_index < *run_end {
        return (finished_underline, finished_strikethrough);
    }

    let mut style_run = decorations.get(*dec_ix);
    while let Some(run) = style_run {
        *dec_ix += 1;
        if glyph_index < *run_end + (run.len as usize) {
            break;
        }
        *run_end += run.len as usize;
        style_run = decorations.get(*dec_ix);
    }

    if let Some(style_run) = style_run {
        if let Some((_, underline_style)) = current_underline
            && style_run.underline.as_ref() != Some(underline_style)
        {
            finished_underline = current_underline.take();
        }
        if let Some(run_underline) = style_run.underline.as_ref() {
            current_underline.get_or_insert((
                point(origin_x, glyph_origin.y + u_y_off),
                UnderlineStyle {
                    color: Some(run_underline.color.unwrap_or(style_run.color)),
                    thickness: run_underline.thickness,
                    wavy: run_underline.wavy,
                },
            ));
        }

        if let Some((_, strikethrough_style)) = current_strikethrough
            && style_run.strikethrough.as_ref() != Some(strikethrough_style)
        {
            finished_strikethrough = current_strikethrough.take();
        }
        if let Some(run_strikethrough) = style_run.strikethrough.as_ref() {
            current_strikethrough.get_or_insert((
                point(origin_x, glyph_origin.y + strike_y_off),
                StrikethroughStyle {
                    color: Some(run_strikethrough.color.unwrap_or(style_run.color)),
                    thickness: run_strikethrough.thickness,
                },
            ));
        }

        *run_end += style_run.len as usize;
        *color = style_run.color;
    } else {
        *run_end = layout_len;
        finished_underline = current_underline.take();
        finished_strikethrough = current_strikethrough.take();
    }

    (finished_underline, finished_strikethrough)
}

#[allow(clippy::too_many_arguments)]
fn paint_line_background_culled(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    align: TextAlign,
    align_width: Pixels,
    decorations: &[DecorationRun],
    wrap_boundaries: &[WrapBoundary],
    skip_wraps: usize,
    cull_bottom: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    if !decorations.iter().any(|run| run.background_color.is_some()) {
        return;
    }

    window.paint_layer(|window| {
        let text_system = cx.text_system().clone();
        let mut dec_ix = 0usize;
        let mut run_end = 0usize;
        let mut current_background: Option<(Point<Pixels>, Hsla)> = None;

        let (start_run_ix, start_glyph_ix, vis_y) = if skip_wraps > 0 {
            let wb = wrap_boundaries[skip_wraps - 1];
            let vis_y = origin.y + line_height * (skip_wraps as f32);
            let mut pre_wraps = wrap_boundaries[..skip_wraps].iter().peekable();
            'pre: for (r_ix, run) in layout.runs.iter().enumerate() {
                for (g_ix, glyph) in run.glyphs.iter().enumerate() {
                    if pre_wraps.peek()
                        == Some(&&WrapBoundary {
                            run_ix: r_ix,
                            glyph_ix: g_ix,
                        })
                    {
                        pre_wraps.next();
                        if glyph.index < run_end {
                            if let Some((bg_origin, _)) = current_background.as_mut() {
                                bg_origin.x = origin.x;
                                bg_origin.y += line_height;
                            }
                        } else {
                            current_background = None;
                        }
                        if r_ix == wb.run_ix && g_ix == wb.glyph_ix {
                            break 'pre;
                        }
                    }
                    if glyph.index >= run_end {
                        let mut style_run = decorations.get(dec_ix);
                        while let Some(d_run) = style_run {
                            dec_ix += 1;
                            if glyph.index < run_end + (d_run.len as usize) {
                                break;
                            }
                            run_end += d_run.len as usize;
                            style_run = decorations.get(dec_ix);
                        }
                        if let Some(style_run) = style_run {
                            if let Some((_, bg_color)) = &current_background
                                && style_run.background_color.as_ref() != Some(bg_color)
                            {
                                current_background = None;
                            }
                            if let Some(run_bg) = style_run.background_color {
                                current_background.get_or_insert((origin, run_bg));
                            }
                            run_end += style_run.len as usize;
                        } else {
                            run_end = layout.len;
                            current_background = None;
                        }
                    }
                }
            }
            if let Some((bg_origin, _)) = current_background.as_mut() {
                bg_origin.x = origin.x;
                bg_origin.y = vis_y;
            }
            (wb.run_ix, wb.glyph_ix, vis_y)
        } else {
            (0usize, 0usize, origin.y)
        };

        let mut wraps = wrap_boundaries[skip_wraps..].iter().peekable();
        let initial_last_glyph_x = if skip_wraps > 0 {
            layout
                .runs
                .get(start_run_ix)
                .and_then(|r| r.glyphs.get(start_glyph_ix))
                .map_or(px(0.), |g| g.position.x)
        } else {
            px(0.)
        };
        let mut glyph_origin = point(
            aligned_origin_x(
                origin,
                align_width,
                initial_last_glyph_x,
                align,
                layout,
                wraps.peek(),
            ),
            vis_y,
        );
        let mut anchor_x = glyph_origin.x;
        let mut anchor_position = initial_last_glyph_x;
        let mut max_glyph_size = size(px(0.), px(0.));
        let mut ended_early = false;

        'runs: for (run_ix, run) in layout.runs.iter().enumerate().skip(start_run_ix) {
            max_glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;
            let skip_g = if run_ix == start_run_ix {
                start_glyph_ix
            } else {
                0
            };

            for (glyph_ix, glyph) in run.glyphs.iter().enumerate().skip(skip_g) {
                glyph_origin.x = anchor_x + (glyph.position.x - anchor_position);

                if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                    wraps.next();
                    if let Some((background_origin, background_color)) = current_background.as_mut()
                    {
                        if glyph_origin.x == background_origin.x {
                            background_origin.x -= max_glyph_size.width.half();
                        }
                        window.paint_quad(fill(
                            Bounds {
                                origin: *background_origin,
                                size: size(glyph_origin.x - background_origin.x, line_height),
                            },
                            *background_color,
                        ));
                        if glyph.index < run_end {
                            background_origin.x = origin.x;
                            background_origin.y += line_height;
                        } else {
                            current_background = None;
                        }
                    }

                    glyph_origin.y += line_height;
                    if glyph_origin.y >= cull_bottom {
                        ended_early = true;
                        current_background = None;
                        break 'runs;
                    }
                    glyph_origin.x = aligned_origin_x(
                        origin,
                        align_width,
                        glyph.position.x,
                        align,
                        layout,
                        wraps.peek(),
                    );
                    anchor_x = glyph_origin.x;
                    anchor_position = glyph.position.x;
                }

                let mut finished_background: Option<(Point<Pixels>, Hsla)> = None;
                if glyph.index >= run_end {
                    let mut style_run = decorations.get(dec_ix);
                    while let Some(d_run) = style_run {
                        dec_ix += 1;
                        if glyph.index < run_end + (d_run.len as usize) {
                            break;
                        }
                        run_end += d_run.len as usize;
                        style_run = decorations.get(dec_ix);
                    }
                    if let Some(style_run) = style_run {
                        if let Some((_, background_color)) = &current_background
                            && style_run.background_color.as_ref() != Some(background_color)
                        {
                            finished_background = current_background.take();
                        }
                        if let Some(run_background) = style_run.background_color {
                            current_background.get_or_insert((
                                point(glyph_origin.x, glyph_origin.y),
                                run_background,
                            ));
                        }
                        run_end += style_run.len as usize;
                    } else {
                        run_end = layout.len;
                        finished_background = current_background.take();
                    }
                }

                if let Some((mut background_origin, background_color)) = finished_background {
                    let width = glyph_origin.x - background_origin.x;
                    if background_origin.x == glyph_origin.x {
                        background_origin.x -= max_glyph_size.width.half();
                    }
                    window.paint_quad(fill(
                        Bounds {
                            origin: background_origin,
                            size: size(width, line_height),
                        },
                        background_color,
                    ));
                }
            }
        }

        if !ended_early
            && let Some((mut background_origin, background_color)) = current_background.take()
        {
            let mut last_line_end_x = origin.x + layout.width;
            if let Some(boundary) = wrap_boundaries.last()
                && let Some(glyph) = layout
                    .runs
                    .get(boundary.run_ix)
                    .and_then(|r| r.glyphs.get(boundary.glyph_ix))
            {
                last_line_end_x -= glyph.position.x;
            }
            if last_line_end_x == background_origin.x {
                background_origin.x -= max_glyph_size.width.half();
            }
            window.paint_quad(fill(
                Bounds {
                    origin: background_origin,
                    size: size(last_line_end_x - background_origin.x, line_height),
                },
                background_color,
            ));
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn paint_line_foreground_culled(
    origin: Point<Pixels>,
    layout: &LineLayout,
    line_height: Pixels,
    align: TextAlign,
    align_width: Pixels,
    decorations: &[DecorationRun],
    wrap_boundaries: &[WrapBoundary],
    skip_wraps: usize,
    cull_bottom: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    if layout.runs.is_empty() {
        return;
    }

    window.paint_layer(|window| {
        let padding_top = (line_height - layout.ascent - layout.descent) / 2.;
        let baseline_offset = point(px(0.), padding_top + layout.ascent);
        let u_y_off = underline_y_offset(line_height, layout.ascent, layout.descent);
        let strike_y_off = ((layout.ascent * 0.5) + baseline_offset.y) * 0.5;
        let text_system = cx.text_system().clone();
        let content_mask = window.content_mask();

        let first_glyph_x =
            layout
                .runs
                .first()
                .and_then(|r| r.glyphs.first())
                .map_or(origin.x, |g| {
                    aligned_origin_x(
                        origin,
                        align_width,
                        px(0.0),
                        align,
                        layout,
                        wrap_boundaries.first().as_ref(),
                    ) + g.position.x
                });

        let mut dec_ix = 0usize;
        let mut run_end = 0usize;
        let mut color = gpui::black();
        let mut current_underline: Option<(Point<Pixels>, UnderlineStyle)> = None;
        let mut current_strikethrough: Option<(Point<Pixels>, StrikethroughStyle)> = None;

        let (start_run_ix, start_glyph_ix, vis_y) = if skip_wraps > 0 {
            let wb = wrap_boundaries[skip_wraps - 1];
            let vis_y = origin.y + line_height * (skip_wraps as f32);
            let start_glyph = layout
                .runs
                .get(wb.run_ix)
                .and_then(|r| r.glyphs.get(wb.glyph_ix));

            if let Some(start_glyph) = start_glyph {
                if decorations.len() <= 1 {
                    if let Some(d) = decorations.first() {
                        run_end = d.len as usize;
                        color = d.color;
                        let has_prev = wb.glyph_ix > 0
                            || layout.runs[..wb.run_ix]
                                .iter()
                                .any(|r| !r.glyphs.is_empty());
                        if has_prev {
                            dec_ix = 1;
                            if start_glyph.index < run_end {
                                current_underline = d.underline.map(|u| {
                                    (
                                        point(origin.x, vis_y + u_y_off),
                                        UnderlineStyle {
                                            color: Some(u.color.unwrap_or(d.color)),
                                            thickness: u.thickness,
                                            wavy: u.wavy,
                                        },
                                    )
                                });
                                current_strikethrough = d.strikethrough.map(|s| {
                                    (
                                        point(origin.x, vis_y + strike_y_off),
                                        StrikethroughStyle {
                                            color: Some(s.color.unwrap_or(d.color)),
                                            thickness: s.thickness,
                                        },
                                    )
                                });
                            }
                        }
                    } else {
                        run_end = layout.len;
                    }
                } else {
                    let mut pre_y = origin.y;
                    let mut pre_wraps = wrap_boundaries[..skip_wraps].iter().peekable();
                    'pre: for (r_ix, run) in layout.runs.iter().enumerate() {
                        for (g_ix, glyph) in run.glyphs.iter().enumerate() {
                            if pre_wraps.peek()
                                == Some(&&WrapBoundary {
                                    run_ix: r_ix,
                                    glyph_ix: g_ix,
                                })
                            {
                                pre_wraps.next();
                                pre_y += line_height;
                                if glyph.index < run_end {
                                    if let Some((u_orig, _)) = current_underline.as_mut() {
                                        u_orig.x = origin.x;
                                        u_orig.y += line_height;
                                    }
                                    if let Some((s_orig, _)) = current_strikethrough.as_mut() {
                                        s_orig.x = origin.x;
                                        s_orig.y += line_height;
                                    }
                                } else {
                                    current_underline = None;
                                    current_strikethrough = None;
                                }
                                if r_ix == wb.run_ix && g_ix == wb.glyph_ix {
                                    break 'pre;
                                }
                            }
                            if glyph.index >= run_end {
                                let _ = advance_decoration_for_glyph(
                                    glyph.index,
                                    layout.len,
                                    origin.x,
                                    point(origin.x, pre_y),
                                    u_y_off,
                                    strike_y_off,
                                    decorations,
                                    &mut dec_ix,
                                    &mut run_end,
                                    &mut color,
                                    &mut current_underline,
                                    &mut current_strikethrough,
                                );
                            }
                        }
                    }
                }
                (wb.run_ix, wb.glyph_ix, vis_y)
            } else {
                (0usize, 0usize, origin.y)
            }
        } else {
            (0usize, 0usize, origin.y)
        };

        let mut wraps = wrap_boundaries[skip_wraps..].iter().peekable();
        let initial_last_glyph_x = if skip_wraps > 0 {
            layout
                .runs
                .get(start_run_ix)
                .and_then(|r| r.glyphs.get(start_glyph_ix))
                .map_or(px(0.), |g| g.position.x)
        } else {
            px(0.)
        };
        let mut glyph_origin = point(
            aligned_origin_x(
                origin,
                align_width,
                initial_last_glyph_x,
                align,
                layout,
                wraps.peek(),
            ),
            vis_y,
        );
        let mut anchor_x = glyph_origin.x;
        let mut anchor_position = initial_last_glyph_x;
        let mut max_glyph_size = size(px(0.), px(0.));
        let mut ended_early = false;

        'runs: for (run_ix, run) in layout.runs.iter().enumerate().skip(start_run_ix) {
            max_glyph_size = text_system.bounding_box(run.font_id, layout.font_size).size;
            let skip_g = if run_ix == start_run_ix {
                start_glyph_ix
            } else {
                0
            };

            for (glyph_ix, glyph) in run.glyphs.iter().enumerate().skip(skip_g) {
                glyph_origin.x = anchor_x + (glyph.position.x - anchor_position);

                if wraps.peek() == Some(&&WrapBoundary { run_ix, glyph_ix }) {
                    wraps.next();
                    if let Some((underline_origin, underline_style)) = current_underline.as_mut() {
                        if glyph_origin.x == underline_origin.x {
                            underline_origin.x -= max_glyph_size.width.half();
                        }
                        window.paint_underline(
                            *underline_origin,
                            glyph_origin.x - underline_origin.x,
                            underline_style,
                        );
                        if glyph.index < run_end {
                            underline_origin.x = origin.x;
                            underline_origin.y += line_height;
                        } else {
                            current_underline = None;
                        }
                    }
                    if let Some((strikethrough_origin, strikethrough_style)) =
                        current_strikethrough.as_mut()
                    {
                        if glyph_origin.x == strikethrough_origin.x {
                            strikethrough_origin.x -= max_glyph_size.width.half();
                        }
                        window.paint_strikethrough(
                            *strikethrough_origin,
                            glyph_origin.x - strikethrough_origin.x,
                            strikethrough_style,
                        );
                        if glyph.index < run_end {
                            strikethrough_origin.x = origin.x;
                            strikethrough_origin.y += line_height;
                        } else {
                            current_strikethrough = None;
                        }
                    }

                    glyph_origin.y += line_height;
                    if glyph_origin.y >= cull_bottom {
                        ended_early = true;
                        current_underline = None;
                        current_strikethrough = None;
                        break 'runs;
                    }
                    glyph_origin.x = aligned_origin_x(
                        origin,
                        align_width,
                        glyph.position.x,
                        align,
                        layout,
                        wraps.peek(),
                    );
                    anchor_x = glyph_origin.x;
                    anchor_position = glyph.position.x;
                }

                let (finished_underline, finished_strikethrough) = advance_decoration_for_glyph(
                    glyph.index,
                    layout.len,
                    glyph_origin.x,
                    glyph_origin,
                    u_y_off,
                    strike_y_off,
                    decorations,
                    &mut dec_ix,
                    &mut run_end,
                    &mut color,
                    &mut current_underline,
                    &mut current_strikethrough,
                );

                if let Some((mut underline_origin, underline_style)) = finished_underline {
                    if underline_origin.x == glyph_origin.x {
                        underline_origin.x -= max_glyph_size.width.half();
                    }
                    window.paint_underline(
                        underline_origin,
                        glyph_origin.x - underline_origin.x,
                        &underline_style,
                    );
                }

                if let Some((mut strikethrough_origin, strikethrough_style)) =
                    finished_strikethrough
                {
                    if strikethrough_origin.x == glyph_origin.x {
                        strikethrough_origin.x -= max_glyph_size.width.half();
                    }
                    window.paint_strikethrough(
                        strikethrough_origin,
                        glyph_origin.x - strikethrough_origin.x,
                        &strikethrough_style,
                    );
                }

                let max_glyph_bounds = Bounds {
                    origin: glyph_origin,
                    size: max_glyph_size,
                };
                if max_glyph_bounds.intersects(&content_mask.bounds) {
                    let vertical_offset = point(px(0.0), glyph.position.y);
                    let _ = if glyph.is_emoji {
                        window.paint_emoji(
                            glyph_origin + baseline_offset + vertical_offset,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                        )
                    } else {
                        window.paint_glyph(
                            glyph_origin + baseline_offset + vertical_offset,
                            run.font_id,
                            glyph.id,
                            layout.font_size,
                            color,
                        )
                    };
                }
            }
        }

        if !ended_early {
            let mut last_line_end_x = first_glyph_x + layout.width;
            if let Some(boundary) = wrap_boundaries.last()
                && let Some(glyph) = layout
                    .runs
                    .get(boundary.run_ix)
                    .and_then(|r| r.glyphs.get(boundary.glyph_ix))
            {
                last_line_end_x -= glyph.position.x;
            }

            if let Some((mut underline_start, underline_style)) = current_underline.take() {
                if last_line_end_x == underline_start.x {
                    underline_start.x -= max_glyph_size.width.half();
                }
                window.paint_underline(
                    underline_start,
                    last_line_end_x - underline_start.x,
                    &underline_style,
                );
            }

            if let Some((mut strikethrough_start, strikethrough_style)) =
                current_strikethrough.take()
            {
                if last_line_end_x == strikethrough_start.x {
                    strikethrough_start.x -= max_glyph_size.width.half();
                }
                window.paint_strikethrough(
                    strikethrough_start,
                    last_line_end_x - strikethrough_start.x,
                    &strikethrough_style,
                );
            }
        }
    });
}

fn paint_text_layout_culled(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    highlights: &[HighlightRun],
    cull_top: Pixels,
    cull_bottom: Pixels,
    window: &mut Window,
    cx: &mut App,
) {
    let line_height = layout.line_height();
    let text_style = window.text_style();
    let align = text_style.text_align;
    let align_width = bounds.size.width;
    let mut line_origin = bounds.origin;
    let mut line_start = 0usize;
    let mut hl_ix = 0usize;
    let mut decorations: SmallVec<[DecorationRun; 8]> = SmallVec::new();

    for line in layout.line_layouts() {
        let line_len = line.len();
        let line_bottom = line_origin.y + line.size(line_height).height;
        if line_origin.y >= cull_bottom {
            break;
        }
        if line_bottom > cull_top && !line.unwrapped_layout.runs.is_empty() {
            build_line_decorations(
                line_start,
                line_len,
                &text_style,
                highlights,
                &mut hl_ix,
                &mut decorations,
            );
            let skip_wraps = if line_origin.y < cull_top && line_height > px(0.) {
                let n = ((cull_top - line_origin.y) / line_height).floor();
                if n.is_finite() && n > 0.0 {
                    (n as usize).min(line.wrap_boundaries.len())
                } else {
                    0
                }
            } else {
                0
            };

            paint_line_background_culled(
                line_origin,
                &line.unwrapped_layout,
                line_height,
                align,
                align_width,
                &decorations,
                &line.wrap_boundaries,
                skip_wraps,
                cull_bottom,
                window,
                cx,
            );
            paint_line_foreground_culled(
                line_origin,
                &line.unwrapped_layout,
                line_height,
                align,
                align_width,
                &decorations,
                &line.wrap_boundaries,
                skip_wraps,
                cull_bottom,
                window,
                cx,
            );
        }
        line_origin.y = line_bottom;
        line_start += line_len + 1;
    }
}

/// Iterates visual-line background rects for `sel` using `layout`'s already-shaped
/// `wrap_boundaries`, avoiding GPUI's `position_for_index` wrap-boundary ambiguity
/// (which maps the first byte of a wrapped line onto the end of the previous visual line).
pub(crate) fn for_each_text_range_rect(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    emit: impl FnMut(Bounds<Pixels>),
) {
    for_each_text_range_rect_clipped(layout, bounds, sel, None, emit);
}

pub(crate) fn for_each_text_range_rect_clipped(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    clip: Option<Bounds<Pixels>>,
    mut emit: impl FnMut(Bounds<Pixels>),
) {
    if let Some(clip) = clip
        && (bounds.bottom() <= clip.top() || bounds.top() >= clip.bottom())
    {
        return;
    }

    let line_height = layout.line_height();
    let mut cur_y = bounds.top();
    let mut line_start = 0usize;

    for line in layout.line_layouts() {
        let line_len = line.len();
        let line_end = line_start + line_len;
        let line_sz = line.size(line_height);
        let line_bottom = cur_y + line_sz.height;

        if let Some(clip) = clip {
            if cur_y >= clip.bottom() {
                break;
            }
            if line_bottom <= clip.top() {
                cur_y = line_bottom;
                line_start = line_end + 1;
                continue;
            }
        }

        if line_len == 0 && sel.start <= line_start && sel.end > line_end {
            emit(Bounds::from_corners(
                point(bounds.left(), cur_y),
                point(bounds.left() + px(6.0), cur_y + line_height),
            ));
        } else if sel.start < line_end && sel.end > line_start {
            let s0 = sel.start.max(line_start) - line_start;
            let s1 = sel.end.min(line_end) - line_start;
            let mut vis_start = 0usize;
            let mut vis_y = cur_y;

            let boundary_indices = line.wrap_boundaries.iter().filter_map(|wb| {
                line.unwrapped_layout
                    .runs
                    .get(wb.run_ix)
                    .and_then(|run| run.glyphs.get(wb.glyph_ix))
                    .map(|glyph| glyph.index)
            });

            for vis_end in boundary_indices.chain(std::iter::once(line_len)) {
                if let Some(clip) = clip
                    && vis_y >= clip.bottom()
                {
                    break;
                }
                let vis_end = vis_end.clamp(vis_start, line_len);
                let vis_visible = clip.is_none_or(|c| vis_y + line_height > c.top());
                if vis_visible && s0 < vis_end && s1 > vis_start {
                    let cs = s0.max(vis_start);
                    let ce = s1.min(vis_end);
                    let vis_start_x = line.unwrapped_layout.x_for_index(vis_start);
                    let x0 = line.unwrapped_layout.x_for_index(cs) - vis_start_x;
                    let x1 = line.unwrapped_layout.x_for_index(ce) - vis_start_x;
                    if x1 > x0 {
                        emit(Bounds::from_corners(
                            point(bounds.left() + x0, vis_y),
                            point(bounds.left() + x1, vis_y + line_height),
                        ));
                    }
                }
                vis_start = vis_end;
                vis_y += line_height;
            }
        }

        cur_y = line_bottom;
        line_start = line_end + 1;
    }
}

/// Paints background quads behind `StyledText` using its already-shaped
/// `TextLayout` so highlight boundaries never split `TextRun`s or alter line wrapping.
fn paint_text_range(
    layout: &TextLayout,
    bounds: Bounds<Pixels>,
    sel: &Range<usize>,
    bg: Hsla,
    clip: Option<Bounds<Pixels>>,
    window: &mut Window,
) {
    for_each_text_range_rect_clipped(layout, bounds, sel, clip, |rect| {
        window.paint_quad(fill(rect, bg));
    });
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        if let Some(ref highlights) = self.highlights
            && !highlights.is_empty()
        {
            let runs = compute_text_runs(self.plain.as_ref(), &window.text_style(), highlights);
            let inner = std::mem::replace(&mut self.inner, StyledText::new(self.plain.clone()));
            self.inner = inner.with_runs(runs);
        }
        self.inner.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.inner
            .prepaint(id, inspector_id, bounds, request_layout, window, cx);
        self.registry.borrow_mut().push(RenderedTextBlock {
            item_id: self.item_id,
            idx: self.item_idx,
            base_offset: self.base_offset,
            plain: self.plain.clone(),
            bounds,
            layout: self.inner.layout().clone(),
            links: Rc::clone(&self.links),
        });
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let clip = window.content_mask().bounds;
        if clip.size.width <= px(0.) || clip.size.height <= px(0.) {
            return;
        }
        let line_height = self.inner.layout().line_height();
        let cull_top = clip.top() - line_height;
        let cull_bottom = clip.bottom() + line_height;
        if bounds.bottom() <= cull_top || bounds.top() >= cull_bottom {
            return;
        }

        if let Some(ref highlights) = self.highlights
            && self.plain.len() == self.inner.layout().len()
        {
            paint_text_layout_culled(
                self.inner.layout(),
                bounds,
                highlights,
                cull_top,
                cull_bottom,
                window,
                cx,
            );
        } else {
            self.inner.paint(
                id,
                inspector_id,
                bounds,
                request_layout,
                prepaint,
                window,
                cx,
            );
        }

        let theme = ChatTheme::global(cx);
        if let Some(ref res) = self.search_results {
            let start = res.matches.partition_point(|m| m.item_idx < self.item_idx);
            let seg_start = self.base_offset;
            let seg_end = seg_start + self.plain.len();
            for (offset, m) in res.matches[start..].iter().enumerate() {
                if m.item_idx != self.item_idx {
                    break;
                }
                let local_s = m.start_col.max(seg_start);
                let local_e = m.end_col.min(seg_end);
                if local_s < local_e {
                    let is_current = res.current == Some(start + offset);
                    let bg = if is_current {
                        theme.search_match_active_bg
                    } else {
                        theme.search_match_bg
                    };
                    paint_text_range(
                        self.inner.layout(),
                        bounds,
                        &((local_s - seg_start)..(local_e - seg_start)),
                        bg,
                        Some(clip),
                        window,
                    );
                }
            }
        }
        for qr in &self.quote_ranges {
            let s = qr.start.min(self.plain.len());
            let e = qr.end.min(self.plain.len());
            if s < e {
                paint_text_range(
                    self.inner.layout(),
                    bounds,
                    &(s..e),
                    theme.accent.opacity(0.22),
                    Some(clip),
                    window,
                );
            }
        }
        if let Some(sel) = self.sel_range.as_ref().filter(|r| !r.is_empty()) {
            paint_text_range(
                self.inner.layout(),
                bounds,
                sel,
                theme.selection_bg,
                Some(clip),
                window,
            );
        }
    }
}

pub(crate) fn table_plain_text(markdown: &str, allow_incomplete_links: bool) -> String {
    let defaults = ChatTheme::vesper();
    if let Some(layout) = build_table_layout(
        markdown,
        gpui::black(),
        gpui::black(),
        gpui::black(),
        defaults.info,
        defaults.success,
        None,
        allow_incomplete_links,
    ) {
        layout.plain_text
    } else {
        parse_markdown_inline_plain(markdown, allow_incomplete_links).into_owned()
    }
}

pub fn plain_text_for_item(item: &ChatBlockItem) -> Option<String> {
    match item.kind() {
        BlockKind::Text | BlockKind::Heading | BlockKind::ListItem => {
            Some(parse_markdown_inline_plain(item.markdown(), false).into_owned())
        }
        BlockKind::Quote => {
            if let Some(focused) = crate::quote::extract_focused_quote(item.raw_text()) {
                Some(focused.context_text)
            } else {
                Some(parse_markdown_inline_plain(item.markdown(), false).into_owned())
            }
        }
        BlockKind::Code => Some(item.raw_text().to_string()),
        BlockKind::Table => Some(table_plain_text(item.markdown(), false)),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedSelection {
    pub start_ix: usize,
    pub end_ix: usize,
    pub start_offset: usize,
    pub end_offset: usize,
}

impl ResolvedSelection {
    pub fn range_for_index(&self, item_idx: usize, plain_len: usize) -> Option<Range<usize>> {
        if item_idx < self.start_ix || item_idx > self.end_ix {
            return None;
        }
        let s = if item_idx == self.start_ix {
            self.start_offset.min(plain_len)
        } else {
            0
        };
        let e = if item_idx == self.end_ix {
            self.end_offset.min(plain_len)
        } else {
            plain_len
        };
        (s < e).then_some(s..e)
    }
}

impl ChatSelection {
    pub fn is_empty(&self) -> bool {
        self.anchor == self.focus
    }

    pub fn ordered(
        &self,
        items: &[ChatBlockItem],
    ) -> Option<(usize, usize, TextAnchor, TextAnchor)> {
        let mut a_ix = None;
        let mut f_ix = None;
        for (ix, item) in items.iter().enumerate() {
            if item.id == self.anchor.item_id {
                a_ix = Some(ix);
            }
            if item.id == self.focus.item_id {
                f_ix = Some(ix);
            }
            if a_ix.is_some() && f_ix.is_some() {
                break;
            }
        }
        let (a_ix, f_ix) = (a_ix?, f_ix?);
        if (a_ix, self.anchor.offset) <= (f_ix, self.focus.offset) {
            Some((a_ix, f_ix, self.anchor, self.focus))
        } else {
            Some((f_ix, a_ix, self.focus, self.anchor))
        }
    }

    /// Resolves selection indices in O(1) when the cached `(anchor_id, anchor_ix, focus_id, focus_ix)`
    /// hint still matches `items`, falling back to a reverse scan from the visible tail.
    pub fn resolve_with_hint(
        &self,
        items: &[ChatBlockItem],
        hint: Option<(u64, usize, u64, usize)>,
    ) -> Option<(ResolvedSelection, (u64, usize, u64, usize))> {
        let mut a_ix = hint.and_then(|(aid, aix, _, _)| {
            (aid == self.anchor.item_id
                && items.get(aix).is_some_and(|b| b.id == self.anchor.item_id))
            .then_some(aix)
        });
        let mut f_ix = hint.and_then(|(_, _, fid, fix)| {
            (fid == self.focus.item_id
                && items.get(fix).is_some_and(|b| b.id == self.focus.item_id))
            .then_some(fix)
        });
        if a_ix.is_none() || f_ix.is_none() {
            for (ix, item) in items.iter().enumerate().rev() {
                if a_ix.is_none() && item.id == self.anchor.item_id {
                    a_ix = Some(ix);
                }
                if f_ix.is_none() && item.id == self.focus.item_id {
                    f_ix = Some(ix);
                }
                if a_ix.is_some() && f_ix.is_some() {
                    break;
                }
            }
        }
        let (a_ix, f_ix) = (a_ix?, f_ix?);
        let next_hint = (self.anchor.item_id, a_ix, self.focus.item_id, f_ix);
        let resolved = if (a_ix, self.anchor.offset) <= (f_ix, self.focus.offset) {
            ResolvedSelection {
                start_ix: a_ix,
                end_ix: f_ix,
                start_offset: self.anchor.offset,
                end_offset: self.focus.offset,
            }
        } else {
            ResolvedSelection {
                start_ix: f_ix,
                end_ix: a_ix,
                start_offset: self.focus.offset,
                end_offset: self.anchor.offset,
            }
        };
        Some((resolved, next_hint))
    }

    /// Returns `(has_any_text, has_non_whitespace_text)` without joining or retaining strings.
    pub fn text_flags(&self, items: &[ChatBlockItem]) -> (bool, bool) {
        let Some((start_ix, end_ix, start, end)) = self.ordered(items) else {
            return (false, false);
        };
        let mut has_any = false;
        for (ix, item) in items.iter().enumerate().take(end_ix + 1).skip(start_ix) {
            let Some(plain) = plain_text_for_item(item) else {
                continue;
            };
            let s = if ix == start_ix {
                clamp_char_boundary(&plain, start.offset)
            } else {
                0
            };
            let e = if ix == end_ix {
                clamp_char_boundary(&plain, end.offset)
            } else {
                plain.len()
            };
            if s < e {
                has_any = true;
                if !plain[s..e].trim().is_empty() {
                    return (true, true);
                }
            }
        }
        (has_any, false)
    }

    pub fn extract_text(&self, items: &[ChatBlockItem]) -> String {
        let Some((start_ix, end_ix, start, end)) = self.ordered(items) else {
            return String::new();
        };
        let mut parts = Vec::new();
        for (ix, item) in items.iter().enumerate().take(end_ix + 1).skip(start_ix) {
            let Some(plain) = plain_text_for_item(item) else {
                continue;
            };
            let s = if ix == start_ix {
                clamp_char_boundary(&plain, start.offset)
            } else {
                0
            };
            let e = if ix == end_ix {
                clamp_char_boundary(&plain, end.offset)
            } else {
                plain.len()
            };
            if s < e {
                parts.push(plain[s..e].to_string());
            }
        }
        parts.join("\n")
    }
}

pub use aera_text::{clamp_char_boundary, word_range_at};

fn hit_test_direct_ordered<'a>(
    blocks: impl Iterator<Item = &'a RenderedTextBlock>,
    pos: Point<Pixels>,
) -> Option<TextAnchor> {
    for blk in blocks {
        if blk.bounds.contains(&pos)
            && let Ok(idx) = blk.layout.index_for_position(pos)
        {
            return Some(TextAnchor {
                item_id: blk.item_id,
                offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
            });
        }
    }
    None
}

/// Strict hit-test for double/triple clicks: only matches when `pos` lands
/// directly on a text block's rendered text, never falling back to a neighboring block.
pub fn hit_test_direct(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<TextAnchor> {
    if blocks.is_sorted_by_key(|b| (b.idx, b.base_offset)) {
        return hit_test_direct_ordered(blocks.iter(), pos);
    }
    let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.idx, b.base_offset));
    hit_test_direct_ordered(sorted.into_iter(), pos)
}

pub fn hit_test_link(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<String> {
    for blk in blocks {
        if blk.bounds.contains(&pos)
            && !blk.links.is_empty()
            && let Ok(idx) = blk.layout.index_for_position(pos)
            && let Some(link) = blk
                .links
                .iter()
                .find(|l| idx >= l.range.start && idx < l.range.end)
        {
            return Some(link.url.clone());
        }
    }
    None
}

fn horizontal_distance(bounds: Bounds<Pixels>, x: Pixels) -> Pixels {
    if x < bounds.left() {
        bounds.left() - x
    } else if x > bounds.right() {
        x - bounds.right()
    } else {
        px(0.)
    }
}

fn hit_test_blocks_ordered<'a>(
    blocks: impl DoubleEndedIterator<Item = &'a RenderedTextBlock> + Clone,
    pos: Point<Pixels>,
) -> Option<TextAnchor> {
    // Exact 2D containment (handles multi-column table cells sharing a Y band)
    for blk in blocks.clone() {
        if blk.bounds.contains(&pos) {
            let idx = match blk.layout.index_for_position(pos) {
                Ok(i) | Err(i) => i,
            };
            return Some(TextAnchor {
                item_id: blk.item_id,
                offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
            });
        }
    }

    // Vertical band overlap: pick the cell/block closest in X (identical to first match for 1D blocks)
    let mut y_match: Option<(&RenderedTextBlock, Pixels)> = None;
    for blk in blocks.clone() {
        if pos.y >= blk.bounds.top() && pos.y <= blk.bounds.bottom() {
            let dx = horizontal_distance(blk.bounds, pos.x);
            if y_match.is_none_or(|(_, best_dx)| dx < best_dx) {
                y_match = Some((blk, dx));
            }
        }
    }
    if let Some((blk, _)) = y_match {
        let idx = match blk.layout.index_for_position(pos) {
            Ok(i) | Err(i) => i,
        };
        return Some(TextAnchor {
            item_id: blk.item_id,
            offset: blk.base_offset + clamp_char_boundary(&blk.plain, idx),
        });
    }

    // Above first visible text block -> start of first block; in gap -> start of next block (closest column in X)
    if let Some(first_after) = blocks.clone().find(|blk| pos.y < blk.bounds.top()) {
        let mut best = first_after;
        let mut best_dx = horizontal_distance(first_after.bounds, pos.x);
        for blk in blocks.clone() {
            if blk.item_id == first_after.item_id
                && pos.y < blk.bounds.top()
                && blk.bounds.top() < first_after.bounds.bottom()
            {
                let dx = horizontal_distance(blk.bounds, pos.x);
                if dx < best_dx {
                    best = blk;
                    best_dx = dx;
                }
            }
        }
        return Some(TextAnchor {
            item_id: best.item_id,
            offset: best.base_offset,
        });
    }

    // Below last visible text block -> end of last block
    let last = blocks.last()?;
    Some(TextAnchor {
        item_id: last.item_id,
        offset: last.base_offset + last.plain.len(),
    })
}

pub fn hit_test_blocks(blocks: &[RenderedTextBlock], pos: Point<Pixels>) -> Option<TextAnchor> {
    if blocks.is_empty() {
        return None;
    }
    if blocks.is_sorted_by_key(|b| (b.idx, b.base_offset)) {
        return hit_test_blocks_ordered(blocks.iter(), pos);
    }
    let mut sorted: Vec<&RenderedTextBlock> = blocks.iter().collect();
    sorted.sort_by_key(|b| (b.idx, b.base_offset));
    hit_test_blocks_ordered(sorted.iter().copied(), pos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ChatSessionModel;

    #[test]
    fn extracts_cross_block_selection_even_reversed() {
        let mut model = ChatSessionModel::default();
        model.load_initial_demo();
        let text_indices: Vec<usize> = model
            .items
            .iter()
            .enumerate()
            .filter_map(|(i, b)| plain_text_for_item(b).map(|_| i))
            .take(3)
            .collect();
        assert!(text_indices.len() >= 2);
        let first_id = model.items[text_indices[0]].id;
        let second_id = model.items[text_indices[1]].id;
        let second_plain = plain_text_for_item(&model.items[text_indices[1]]).expect("text block");

        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: second_id,
                offset: second_plain.len().min(6),
            },
            focus: TextAnchor {
                item_id: first_id,
                offset: 0,
            },
        };
        let extracted = sel.extract_text(&model.items);
        assert!(extracted.contains('\n'));
        assert_ne!(extracted, "");
    }

    #[test]
    fn double_click_word_boundary_works_for_cyrillic_and_identifiers() {
        let s = "Привет, gpui_list!";
        let r1 = word_range_at(s, 4);
        assert_eq!(&s[r1], "Привет");
        let r2 = word_range_at(s, "Привет, g".len() + 3);
        assert_eq!(&s[r2], "gpui_list");
    }

    #[test]
    fn table_plain_text_and_offsets_produce_clean_tsv_and_selection() {
        use crate::model::{AuthorRole, ChatBlockItem, TextKind};

        let item = ChatBlockItem::text(
            42,
            1,
            AuthorRole::Agent,
            TextKind::Table,
            "| Name | Info |\n|---|---|\n| **Alpha** | `# 1` |\n| [Beta](https://example.com) | ok |",
            None,
        )
        .with_turn_bounds(true, true);
        let plain = plain_text_for_item(&item).expect("table plain text");
        assert_eq!(plain, "Name\tInfo\nAlpha\t# 1\nBeta\tok");

        let layout = build_table_layout(
            item.markdown(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            gpui::black(),
            None,
            false,
        )
        .expect("table layout");
        assert_eq!(layout.header_cells[0].base_offset, 0);
        assert_eq!(layout.header_cells[1].base_offset, "Name\t".len());
        assert_eq!(layout.body_rows[0][0].base_offset, "Name\tInfo\n".len());
        assert_eq!(layout.body_rows[0][1].plain, "# 1");
        assert_eq!(layout.body_rows[1][0].links.len(), 1);

        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: 42,
                offset: layout.body_rows[0][0].base_offset,
            },
            focus: TextAnchor {
                item_id: 42,
                offset: layout.body_rows[0][1].base_offset + layout.body_rows[0][1].plain.len(),
            },
        };
        assert_eq!(sel.extract_text(&[item]), "Alpha\t# 1");
    }

    #[test]
    fn resolve_with_hint_uses_cached_indices_and_recovers_after_splice() {
        let mut items = vec![
            ChatBlockItem::text(
                10,
                1,
                crate::model::AuthorRole::User,
                crate::model::TextKind::Paragraph,
                "aaa",
                None,
            ),
            ChatBlockItem::text(
                20,
                1,
                crate::model::AuthorRole::Agent,
                crate::model::TextKind::Paragraph,
                "bbb",
                None,
            ),
            ChatBlockItem::text(
                30,
                2,
                crate::model::AuthorRole::Agent,
                crate::model::TextKind::Paragraph,
                "ccc",
                None,
            ),
        ];
        let sel = ChatSelection {
            anchor: TextAnchor {
                item_id: 30,
                offset: 2,
            },
            focus: TextAnchor {
                item_id: 20,
                offset: 1,
            },
        };
        let (r1, hint1) = sel.resolve_with_hint(&items, None).expect("resolve");
        assert_eq!(
            (r1.start_ix, r1.end_ix, r1.start_offset, r1.end_offset),
            (1, 2, 1, 2)
        );
        assert_eq!(hint1, (30, 2, 20, 1));

        // Reuse hint directly.
        let (r2, hint2) = sel
            .resolve_with_hint(&items, Some(hint1))
            .expect("cached resolve");
        assert_eq!((r2.start_ix, r2.end_ix), (1, 2));
        assert_eq!(hint2, hint1);

        // Insert a new item before index 1 so cached indices become stale.
        items.insert(
            0,
            ChatBlockItem::text(
                5,
                0,
                crate::model::AuthorRole::User,
                crate::model::TextKind::Paragraph,
                "zzz",
                None,
            ),
        );
        let (r3, hint3) = sel
            .resolve_with_hint(&items, Some(hint2))
            .expect("recovered resolve");
        assert_eq!(
            (r3.start_ix, r3.end_ix, r3.start_offset, r3.end_offset),
            (2, 3, 1, 2)
        );
        assert_eq!(hint3, (30, 3, 20, 2));
    }

    #[test]
    fn text_flags_distinguish_empty_whitespace_and_content() {
        let items = vec![ChatBlockItem::text(
            1,
            0,
            crate::model::AuthorRole::Agent,
            crate::model::TextKind::Paragraph,
            "   hello",
            None,
        )];
        let empty = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 2,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 2,
            },
        };
        assert_eq!(empty.text_flags(&items), (false, false));

        let ws_only = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 0,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 3,
            },
        };
        assert_eq!(ws_only.text_flags(&items), (true, false));

        let with_text = ChatSelection {
            anchor: TextAnchor {
                item_id: 1,
                offset: 0,
            },
            focus: TextAnchor {
                item_id: 1,
                offset: 8,
            },
        };
        assert_eq!(with_text.text_flags(&items), (true, true));
    }

    #[test]
    fn compute_runs_and_line_decorations_handle_multiline_and_spanning_highlights() {
        let text = "hello world\nsecond line here\nthird";
        let default_style = TextStyle::default();
        let hl_color = gpui::hsla(0.6, 0.8, 0.5, 1.0);
        let bg_color = gpui::hsla(0.1, 0.5, 0.2, 0.8);
        let underline = UnderlineStyle {
            color: Some(hl_color),
            thickness: px(1.0),
            wavy: false,
        };
        let highlights: Vec<HighlightRun> = vec![
            (
                6..18,
                HighlightStyle {
                    color: Some(hl_color),
                    background_color: Some(bg_color),
                    underline: Some(underline),
                    ..Default::default()
                },
            ),
            (
                18..22,
                HighlightStyle {
                    color: Some(hl_color),
                    background_color: Some(bg_color),
                    underline: Some(underline),
                    ..Default::default()
                },
            ),
        ];

        let runs = compute_text_runs(text, &default_style, &highlights);
        let total_run_len: usize = runs.iter().map(|r| r.len).sum();
        assert_eq!(total_run_len, text.len());

        let mut hl_ix = 0usize;
        let mut line_start = 0usize;
        let mut decs: SmallVec<[DecorationRun; 8]> = SmallVec::new();
        for line in text.split('\n') {
            build_line_decorations(
                line_start,
                line.len(),
                &default_style,
                &highlights,
                &mut hl_ix,
                &mut decs,
            );
            let dec_sum: usize = decs.iter().map(|d| d.len as usize).sum();
            assert_eq!(dec_sum, line.len(), "line={line:?}");
            // Coalescing merges the adjacent 18..22 run into 12..18 on line 2.
            if line == "second line here" {
                assert_eq!(decs.len(), 2);
                assert_eq!(decs[0].len, 10);
                assert_eq!(decs[1].len, 6);
            }
            line_start += line.len() + 1;
        }
    }

    #[gpui::test]
    fn selectable_text_culled_paint_and_clipped_rects_work_across_scroll_positions(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::prelude::FluentBuilder;
        use gpui::{Context, IntoElement, ParentElement, Render, Styled, div};

        struct Harness {
            plain: SharedString,
            highlights: SharedHighlights,
            registry: Rc<RefCell<Vec<RenderedTextBlock>>>,
            scroll_y: Pixels,
            align: TextAlign,
        }

        impl Render for Harness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                self.registry.borrow_mut().clear();
                let selectable = SelectableText::new(
                    StyledText::new(self.plain.clone()),
                    1,
                    0,
                    self.plain.clone(),
                    Rc::from([]),
                    Some(0..self.plain.len()),
                    Rc::clone(&self.registry),
                )
                .with_highlights(Rc::clone(&self.highlights))
                .with_quote_ranges(vec![10..50, 80..120]);

                div().w(px(260.)).h(px(140.)).overflow_hidden().child(
                    div()
                        .w_full()
                        .mt(self.scroll_y)
                        .when(self.align == TextAlign::Center, Styled::text_center)
                        .when(self.align == TextAlign::Right, Styled::text_right)
                        .child(selectable),
                )
            }
        }

        let plain: SharedString = (0..24)
            .map(|i| {
                format!(
                    "Line {i:02}: very long wrapped segment with styled tokens and links inside paragraph"
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into();

        let first_link_end = plain.find('\n').unwrap_or(plain.len());
        let hl_style = HighlightStyle {
            color: Some(gpui::hsla(0.55, 0.85, 0.55, 1.0)),
            background_color: Some(gpui::hsla(0.0, 0.0, 0.2, 0.5)),
            underline: Some(UnderlineStyle {
                color: None,
                thickness: px(1.0),
                wavy: false,
            }),
            ..Default::default()
        };
        let strike_style = HighlightStyle {
            strikethrough: Some(StrikethroughStyle {
                color: None,
                thickness: px(1.0),
            }),
            ..Default::default()
        };
        let highlights: SharedHighlights = Rc::from(vec![
            (
                5..first_link_end.saturating_add(40).min(plain.len()),
                hl_style,
            ),
            (
                (plain.len() / 2)..(plain.len() / 2 + 24).min(plain.len()),
                strike_style,
            ),
        ]);
        let registry: Rc<RefCell<Vec<RenderedTextBlock>>> = Rc::new(RefCell::new(Vec::new()));

        let (view, cx) = cx.add_window_view(|_window, _cx| Harness {
            plain: plain.clone(),
            highlights: Rc::clone(&highlights),
            registry: Rc::clone(&registry),
            scroll_y: px(0.),
            align: TextAlign::Left,
        });

        // Draw top, mid, bottom, completely-below, completely-above, center & right aligned.
        for (scroll_y, align) in [
            (px(0.), TextAlign::Left),
            (px(-180.), TextAlign::Left),
            (px(-420.), TextAlign::Center),
            (px(-240.), TextAlign::Right),
            (px(500.), TextAlign::Left),
            (px(-2000.), TextAlign::Left),
        ] {
            cx.update(|window, cx| {
                view.update(cx, |h, _cx| {
                    h.scroll_y = scroll_y;
                    h.align = align;
                });
                window.draw(cx).clear(cx);
            });
        }

        // Verify clipped selection rect helper at y=0 against unclipped rects.
        cx.update(|window, cx| {
            view.update(cx, |h, _cx| {
                h.scroll_y = px(0.);
                h.align = TextAlign::Left;
            });
            window.draw(cx).clear(cx);

            let blocks = registry.borrow();
            let blk = blocks.last().expect("rendered block");
            let full_range = 0..blk.plain.len();
            let mut unclipped = Vec::new();
            for_each_text_range_rect(&blk.layout, blk.bounds, &full_range, |r| {
                unclipped.push(r);
            });
            assert!(unclipped.len() > 24, "expected wrapped lines");

            let clip = Bounds::from_corners(point(px(0.), px(40.)), point(px(300.), px(120.)));
            let mut clipped = Vec::new();
            for_each_text_range_rect_clipped(
                &blk.layout,
                blk.bounds,
                &full_range,
                Some(clip),
                |r| clipped.push(r),
            );
            assert_ne!(clipped.len(), 0);
            assert!(clipped.len() < unclipped.len());
            let expected: Vec<_> = unclipped
                .into_iter()
                .filter(|r| r.bottom() > clip.top() && r.top() < clip.bottom())
                .collect();
            assert_eq!(clipped, expected);
        });
    }
}
