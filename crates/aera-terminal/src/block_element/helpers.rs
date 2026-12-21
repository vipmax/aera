use super::{
    App, BODY_PAD_TOP, BlockFontMetrics, BlockLine, BlockRange, BlockStatus, BlockTerminalSession,
    Bounds, ContentMask, HORIZONTAL_PAD, HeaderButtonKind, PathBuilder, Pixels, Point, Range,
    ShapedLine, SharedString, TERM_FONT, TerminalBlock, TerminalColor, TerminalInlineQuoteSlot,
    TerminalPoint, TerminalShapeCache, TerminalTheme, TextAlign, TextRun, Window,
    collapse_btn_bounds, copy_btn_bounds, fill, font, line_idx_for_body_y_with_metrics,
    paint_chevron, point, px, size,
};

pub(super) fn shape_terminal_line(
    line: &BlockLine,
    term_font: &gpui::Font,
    theme: &TerminalTheme,
    font_size: f32,
    window: &mut Window,
) -> ShapedLine {
    if line.raw_text.is_empty() {
        let run = TextRun {
            len: 0,
            font: term_font.clone(),
            color: theme.foreground.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        return window.text_system().shape_line(
            SharedString::from(""),
            px(font_size),
            &[run],
            None,
        );
    }

    if line.spans.is_empty() {
        let run = TextRun {
            len: line.raw_text.len(),
            font: term_font.clone(),
            color: theme.foreground.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        return window.text_system().shape_line(
            SharedString::from(line.raw_text.clone()),
            px(font_size),
            &[run],
            None,
        );
    }

    let mut runs = Vec::with_capacity(line.spans.len());

    for span in &line.spans {
        if span.is_empty() {
            continue;
        }
        let mut span_font = term_font.clone();
        if span.bold() {
            span_font = span_font.bold();
        }
        if span.italic() {
            span_font = span_font.italic();
        }
        let fg: gpui::Hsla = theme.resolve(span.fg, true).into();
        let bg = (span.bg != TerminalColor::Default).then(|| theme.resolve(span.bg, false).into());
        let underline = span.underline().then(|| gpui::UnderlineStyle {
            thickness: px(1.0),
            color: Some(fg),
            wavy: false,
        });
        runs.push(TextRun {
            len: span.len(),
            font: span_font,
            color: fg,
            background_color: bg,
            underline,
            strikethrough: None,
        });
    }

    if runs.is_empty() {
        runs.push(TextRun {
            len: 0,
            font: term_font.clone(),
            color: theme.foreground.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }

    window.text_system().shape_line(
        SharedString::from(line.raw_text.clone()),
        px(font_size),
        &runs,
        None,
    )
}

pub(super) fn paint_copy_icon(origin: Point<Pixels>, color: gpui::Hsla, window: &mut Window) {
    // Two overlapping 7x8 squares centered inside the 20x20 copy button.
    let s = aera_ui::icon_scale().clamp(0.6, 1.6);
    let cx = origin.x + px(10.0);
    let cy = origin.y + px(10.0);
    let mut front = PathBuilder::stroke(px(1.2 * s));
    let fx = cx - px(5.0 * s);
    let fy = cy - px(3.0 * s);
    front.move_to(point(fx, fy));
    front.line_to(point(fx + px(6.5 * s), fy));
    front.line_to(point(fx + px(6.5 * s), fy + px(7.5 * s)));
    front.line_to(point(fx, fy + px(7.5 * s)));
    front.close();
    if let Ok(path) = front.build() {
        window.paint_path(path, color);
    }

    let mut back = PathBuilder::stroke(px(1.2 * s));
    let bx = cx - px(2.5 * s);
    let by = cy - px(5.5 * s);
    back.move_to(point(bx, by + px(2.0 * s)));
    back.line_to(point(bx, by));
    back.line_to(point(bx + px(6.5 * s), by));
    back.line_to(point(bx + px(6.5 * s), by + px(7.5 * s)));
    back.line_to(point(bx + px(4.5 * s), by + px(7.5 * s)));
    if let Ok(path) = back.build() {
        window.paint_path(path, color);
    }
}

pub(super) struct PreparedHeader {
    pub(super) y_top: Pixels,
    pub(super) is_collapsed: bool,
    pub(super) is_running: bool,
    pub(super) collapse_hovered: bool,
    pub(super) copy_hovered: bool,
    pub(super) text_alpha: f32,
    pub(super) folder_shaped: ShapedLine,
    pub(super) cmd_shaped: ShapedLine,
    pub(super) status_shaped: ShapedLine,
}

pub(super) struct ResolvedQuoteHighlight {
    pub(super) start_block_idx: usize,
    pub(super) start_line_idx: usize,
    pub(super) start_col: usize,
    pub(super) end_block_idx: usize,
    pub(super) end_line_idx: usize,
    pub(super) end_col: usize,
}

pub(super) struct PreparedLine {
    pub(super) y_top: Pixels,
    pub(super) shaped: ShapedLine,
    pub(super) sel_x_range: Option<(Pixels, Pixels)>,
    pub(super) quote_x_ranges: Vec<(Pixels, Pixels)>,
    pub(super) search_x_ranges: Vec<(Pixels, Pixels, bool)>,
}

pub(super) struct PreparedBorder {
    pub(super) y_top: Pixels,
}

#[allow(clippy::too_many_arguments)]
pub(super) fn prepare_header(
    block: &TerminalBlock,
    y_top: Pixels,
    hovered_button: Option<(u64, HeaderButtonKind)>,
    text_alpha: f32,
    term_font: &gpui::Font,
    ui_font: &gpui::Font,
    theme: &TerminalTheme,
    metrics: BlockFontMetrics,
    window: &mut Window,
) -> PreparedHeader {
    let mut folder_color: gpui::Hsla = theme.accent.into();
    folder_color.a *= text_alpha;
    let folder_name = block.folder_display_name();
    let folder_run = TextRun {
        len: folder_name.len(),
        font: ui_font.clone().bold(),
        color: folder_color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let folder_shaped = window.text_system().shape_line(
        SharedString::from(folder_name),
        px(metrics.font_size),
        &[folder_run],
        None,
    );

    let mut cmd_color: gpui::Hsla = theme.foreground.into();
    cmd_color.a *= text_alpha;
    let cmd_text = block.header_display_command();
    let cmd_run = TextRun {
        len: cmd_text.len(),
        font: term_font.clone(),
        color: cmd_color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let cmd_shaped = window.text_system().shape_line(
        SharedString::from(cmd_text),
        px(metrics.font_size),
        &[cmd_run],
        None,
    );

    let status_label = match block.status {
        BlockStatus::Running => "running...".to_owned(),
        BlockStatus::Success => block.duration_string(),
        BlockStatus::Failure => {
            if let Some(code) = block.exit_code {
                format!("exit {code} • {}", block.duration_string())
            } else {
                "failed".to_owned()
            }
        }
        BlockStatus::Cancelled => "cancelled".to_owned(),
    };
    let mut status_color: gpui::Hsla = if block.status == BlockStatus::Failure {
        theme.failure
    } else {
        theme.gutter_foreground
    }
    .into();
    status_color.a *= text_alpha;
    let status_run = TextRun {
        len: status_label.len(),
        font: ui_font.clone(),
        color: status_color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let status_shaped = window.text_system().shape_line(
        SharedString::from(status_label),
        px(metrics.status_font_size),
        &[status_run],
        None,
    );

    PreparedHeader {
        y_top,
        is_collapsed: block.is_collapsed,
        is_running: block.status == BlockStatus::Running,
        collapse_hovered: hovered_button == Some((block.id, HeaderButtonKind::Collapse)),
        copy_hovered: hovered_button == Some((block.id, HeaderButtonKind::Copy)),
        text_alpha,
        folder_shaped,
        cmd_shaped,
        status_shaped,
    }
}

pub(super) fn paint_header(
    ph: &PreparedHeader,
    bounds: Bounds<Pixels>,
    theme: &TerminalTheme,
    metrics: BlockFontMetrics,
    window: &mut Window,
    cx: &mut App,
) {
    let header_h = px(metrics.header_height);
    let h_bounds = Bounds::new(
        point(bounds.origin.x, ph.y_top),
        size(bounds.size.width, header_h),
    );
    window.paint_quad(fill(h_bounds, theme.header_background));
    if ph.text_alpha <= 0.01 {
        return;
    }

    // Collapse button
    let col_bounds = collapse_btn_bounds(h_bounds);
    let mut chevron_color: gpui::Hsla = if ph.collapse_hovered {
        theme.foreground
    } else {
        theme.gutter_foreground
    }
    .into();
    chevron_color.a *= ph.text_alpha;
    paint_chevron(
        point(col_bounds.origin.x + px(9.0), col_bounds.origin.y + px(9.0)),
        ph.is_collapsed,
        chevron_color,
        window,
    );

    // Right side: copy button + status label + running dot
    let cp_bounds = copy_btn_bounds(h_bounds);
    let mut copy_color: gpui::Hsla = if ph.copy_hovered {
        theme.foreground
    } else {
        theme.gutter_foreground
    }
    .into();
    copy_color.a *= ph.text_alpha;
    paint_copy_icon(cp_bounds.origin, copy_color, window);

    let status_line_h = (metrics.status_font_size * 1.28).round().max(12.0);
    let status_x = cp_bounds.origin.x - px(8.0) - ph.status_shaped.width;
    let status_y = ph.y_top + px(((metrics.header_height - status_line_h) * 0.5).max(0.0));
    let _ = ph.status_shaped.paint(
        point(status_x, status_y),
        px(status_line_h),
        TextAlign::Left,
        None,
        window,
        cx,
    );

    let mut left_limit_x = status_x - px(8.0);
    if ph.is_running {
        let dot_x = status_x - px(11.5);
        let dot_y = ph.y_top + px(((metrics.header_height - 5.5) * 0.5).max(0.0));
        let mut dot_color: gpui::Hsla = theme.accent.into();
        dot_color.a *= ph.text_alpha;
        window.paint_quad(fill(
            Bounds::new(point(dot_x, dot_y), size(px(5.5), px(5.5))),
            dot_color,
        ));
        left_limit_x = dot_x - px(8.0);
    }

    // Folder + command on the left
    let text_line_h = (metrics.font_size * 1.34).round().max(14.0);
    let folder_x = bounds.origin.x + px(34.0);
    let text_y = ph.y_top + px(((metrics.header_height - text_line_h) * 0.5).max(0.0));
    let _ = ph.folder_shaped.paint(
        point(folder_x, text_y),
        px(text_line_h),
        TextAlign::Left,
        None,
        window,
        cx,
    );

    let cmd_x = folder_x + ph.folder_shaped.width + px(8.0);
    let cmd_avail_w = (left_limit_x - cmd_x).max(px(0.0));
    if cmd_avail_w > px(4.0) {
        let cmd_mask = ContentMask {
            bounds: Bounds::new(point(cmd_x, ph.y_top), size(cmd_avail_w, header_h)),
        };
        window.with_content_mask(Some(cmd_mask), |window| {
            let _ = ph.cmd_shaped.paint(
                point(cmd_x, text_y),
                px(text_line_h),
                TextAlign::Left,
                None,
                window,
                cx,
            );
        });
    }
}

pub(crate) use aera_text::clamp_char_boundary;

pub fn word_range_at(s: &str, byte_offset: usize) -> Range<usize> {
    aera_text::token_range_at(s, byte_offset, true)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hit_test_terminal_position(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    ranges: &[BlockRange],
    session: &BlockTerminalSession,
    slots: &[TerminalInlineQuoteSlot],
    current_scroll_y: f64,
    current_scroll_x: f64,
    cache: &mut TerminalShapeCache,
    theme: &TerminalTheme,
    metrics: BlockFontMetrics,
    window: &mut Window,
    prefer_down: bool,
) -> Option<TerminalPoint> {
    if ranges.is_empty() || session.blocks.is_empty() {
        return None;
    }

    let rel_y = f64::from(f32::from(pos.y - bounds.origin.y)) + current_scroll_y;
    let raw_idx = ranges
        .partition_point(|r| r.y_end <= rel_y)
        .min(ranges.len() - 1);

    let has_lines = |idx: usize| {
        session
            .blocks
            .get(ranges[idx].block_idx)
            .is_some_and(|b| !b.is_collapsed && !b.lines.is_empty())
    };

    let range_idx = if has_lines(raw_idx) {
        raw_idx
    } else if prefer_down {
        ((raw_idx + 1)..ranges.len())
            .find(|&i| has_lines(i))
            .or_else(|| (0..raw_idx).rev().find(|&i| has_lines(i)))?
    } else {
        (0..raw_idx)
            .rev()
            .find(|&i| has_lines(i))
            .or_else(|| ((raw_idx + 1)..ranges.len()).find(|&i| has_lines(i)))?
    };

    let range = &ranges[range_idx];
    let block = session.blocks.get(range.block_idx)?;
    let lines_y_start = range.y_start + f64::from(metrics.header_height + BODY_PAD_TOP);
    let line_idx = if rel_y < lines_y_start {
        0
    } else {
        line_idx_for_body_y_with_metrics(block, rel_y - lines_y_start, slots, metrics)
    };

    let line = &block.lines[line_idx];
    let rel_x =
        (pos.x - (bounds.origin.x + px(HORIZONTAL_PAD) - px(current_scroll_x as f32))).max(px(0.0));

    let col = if let Some(shaped) = cache.get(block.id, line_idx, block.version, theme.is_dark) {
        shaped.closest_index_for_x(rel_x)
    } else {
        let mut term_font = font(TERM_FONT);
        term_font.weight = metrics.font_weight;
        let shaped = shape_terminal_line(line, &term_font, theme, metrics.font_size, window);
        let col = shaped.closest_index_for_x(rel_x);
        cache.insert(block.id, line_idx, block.version, theme.is_dark, shaped);
        col
    };

    Some(TerminalPoint::new(
        range.block_idx,
        line_idx,
        clamp_char_boundary(&line.raw_text, col),
    ))
}
