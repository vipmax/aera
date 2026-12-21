use super::{
    App, Bounds, CLOSE_BTN_HIT_LEFT, CODE_FONT, CODE_LEFT_PADDING, CachedLine, DiffLineKind,
    DisplayMap, DisplayPoint, ExpandDirection, FileDiffStatus, GUTTER_WIDTH, HeaderAction,
    HeaderStats, HeaderTitle, MultiBufferTheme, PaintFileIconFn, PathBuilder, Pixels, Point,
    ResolvedDisplayLine, ShapeCache, ShapedLine, SharedString, SyntaxHighlighter, TextAlign,
    TextRun, TokenType, Window, can_preview_excerpt, clamp_char_boundary, fill, font,
    header_right_layout, hit_test_header_action_x, paint_chevron, point, prev_char_boundary, px,
    size,
};

pub(super) fn shape_header_lines(
    file_path: &str,
    file_status: FileDiffStatus,
    additions: usize,
    deletions: usize,
    code_font: &gpui::Font,
    theme: &MultiBufferTheme,
    window: &mut Window,
) -> (HeaderTitle, Option<HeaderStats>) {
    let title_color: gpui::Hsla = match file_status {
        FileDiffStatus::Added => theme.fg_added,
        FileDiffStatus::Deleted => theme.fg_deleted,
        _ => theme.fg_primary,
    }
    .into();

    let (title_text, name_len, title_runs) = match file_path.rsplit_once('/') {
        Some((dir, name)) if !dir.is_empty() => {
            let full = format!("{name}  {dir}");
            let name_len = name.len();
            let rest_len = full.len() - name_len;
            let runs = vec![
                TextRun {
                    len: name_len,
                    font: code_font.clone().bold(),
                    color: title_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                },
                TextRun {
                    len: rest_len,
                    font: code_font.clone(),
                    color: theme.fg_muted.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                },
            ];
            (full, name_len, runs)
        }
        _ => {
            let full = file_path.to_string();
            let name_len = full.len();
            let runs = vec![TextRun {
                len: name_len,
                font: code_font.clone().bold(),
                color: title_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            (full, name_len, runs)
        }
    };

    let header_font_size = px(12.5 * theme.zoom());
    let title_shaped = window.text_system().shape_line(
        SharedString::from(title_text.clone()),
        header_font_size,
        &title_runs,
        None,
    );
    let title = HeaderTitle {
        shaped: title_shaped,
        text: title_text,
        name_len,
        color: title_color,
    };

    let stats =
        shape_stats_line(additions, deletions, 1.0, code_font, theme, window).map(|shaped| {
            HeaderStats {
                shaped,
                additions,
                deletions,
            }
        });

    (title, stats)
}

pub(super) fn shape_stats_line(
    additions: usize,
    deletions: usize,
    alpha: f32,
    code_font: &gpui::Font,
    theme: &MultiBufferTheme,
    window: &mut Window,
) -> Option<ShapedLine> {
    if additions == 0 && deletions == 0 {
        return None;
    }
    let mut stats_text = String::new();
    let mut stats_runs = Vec::new();
    if additions > 0 {
        let s = format!("+{additions}");
        let mut color: gpui::Hsla = theme.fg_added.into();
        color.a *= alpha;
        stats_runs.push(TextRun {
            len: s.len(),
            font: code_font.clone().bold(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
        stats_text.push_str(&s);
    }
    if deletions > 0 {
        let prefix = if additions > 0 { " " } else { "" };
        let s = format!("{prefix}-{deletions}");
        let mut color: gpui::Hsla = theme.fg_deleted.into();
        color.a *= alpha;
        stats_runs.push(TextRun {
            len: s.len(),
            font: code_font.clone().bold(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
        stats_text.push_str(&s);
    }
    Some(window.text_system().shape_line(
        SharedString::from(stats_text),
        px(12.0 * theme.zoom()),
        &stats_runs,
        None,
    ))
}

#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
pub(super) fn paint_header_contents(
    origin_x: Pixels,
    origin_y: Pixels,
    width: Pixels,
    line_h: Pixels,
    file_path: &str,
    is_collapsed: bool,
    is_dirty: bool,
    can_close: bool,
    is_close_hovered: bool,
    can_preview: bool,
    is_preview_hovered: bool,
    chevron_color: gpui::Hsla,
    text_alpha: f32,
    title: &HeaderTitle,
    stats: Option<&HeaderStats>,
    code_font: &gpui::Font,
    theme: &MultiBufferTheme,
    file_icon_painter: Option<&PaintFileIconFn>,
    window: &mut Window,
    cx: &mut App,
) {
    if text_alpha <= 0.01 {
        return;
    }

    let scale = theme.zoom();
    let header_font_size = px(12.5 * scale);
    let mut faded_chevron = chevron_color;
    faded_chevron.a *= text_alpha;
    let title_offset_x = if let Some(paint_icon) = file_icon_painter {
        paint_chevron(
            point(origin_x + px(16.0 * scale), origin_y + line_h * 0.5),
            is_collapsed,
            faded_chevron,
            window,
        );
        let icon_scale = aera_ui::icon_scale();
        let icon_size = px((13.0 * icon_scale).min(f32::from(line_h) - 4.0).max(8.0));
        let icon_bounds = Bounds::new(
            point(
                origin_x + px(28.0 * scale),
                origin_y + (line_h - icon_size) * 0.5,
            ),
            size(icon_size, icon_size),
        );
        paint_icon(
            file_path,
            icon_bounds,
            text_alpha,
            theme.fg_secondary,
            Some(theme.bg_file_header),
            window,
            cx,
        );
        px(28.0 * scale) + icon_size + px(6.0 * scale)
    } else {
        paint_chevron(
            point(origin_x + px(17.0 * scale), origin_y + line_h * 0.5),
            is_collapsed,
            faded_chevron,
            window,
        );
        px(34.0 * scale)
    };

    let title_x = origin_x + title_offset_x;
    let name_width = title.shaped.x_for_index(title.name_len);
    let stats_w = stats.map_or(0.0, |s| f32::from(s.shaped.width));
    let layout = header_right_layout(can_close, can_preview, stats_w);
    let right_reserved = px(layout.total_reserved);
    let max_title_w = (width - title_offset_x - right_reserved).max(px(0.0));

    let mut faded_title_color = title.color;
    faded_title_color.a *= text_alpha;
    let mut faded_muted_color: gpui::Hsla = theme.fg_muted.into();
    faded_muted_color.a *= text_alpha;

    let painted_title_w = if text_alpha >= 0.999 && title.shaped.width <= max_title_w {
        let _ = title.shaped.paint(
            point(title_x, origin_y),
            line_h,
            TextAlign::Left,
            None,
            window,
            cx,
        );
        title.shaped.width
    } else if title.shaped.width <= max_title_w {
        let runs = if title.name_len < title.text.len() {
            vec![
                TextRun {
                    len: title.name_len,
                    font: code_font.clone().bold(),
                    color: faded_title_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                },
                TextRun {
                    len: title.text.len() - title.name_len,
                    font: code_font.clone(),
                    color: faded_muted_color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                },
            ]
        } else {
            vec![TextRun {
                len: title.text.len(),
                font: code_font.clone().bold(),
                color: faded_title_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            }]
        };
        let faded_shaped = window.text_system().shape_line(
            SharedString::from(title.text.clone()),
            header_font_size,
            &runs,
            None,
        );
        let _ = faded_shaped.paint(
            point(title_x, origin_y),
            line_h,
            TextAlign::Left,
            None,
            window,
            cx,
        );
        faded_shaped.width
    } else if title.name_len < title.text.len() && max_title_w > name_width + px(14.0) {
        let target_w = (max_title_w - px(9.0)).max(name_width);
        let mut cut = clamp_char_boundary(&title.text, title.shaped.closest_index_for_x(target_w));
        while cut > title.name_len && title.shaped.x_for_index(cut) > target_w {
            cut = prev_char_boundary(&title.text, cut);
        }

        let truncated = format!("{}…", &title.text[..cut]);
        let runs = vec![
            TextRun {
                len: title.name_len,
                font: code_font.clone().bold(),
                color: faded_title_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            },
            TextRun {
                len: truncated.len() - title.name_len,
                font: code_font.clone(),
                color: faded_muted_color,
                background_color: None,
                underline: None,
                strikethrough: None,
            },
        ];

        let truncated_shaped = window.text_system().shape_line(
            SharedString::from(truncated),
            header_font_size,
            &runs,
            None,
        );
        let _ = truncated_shaped.paint(
            point(title_x, origin_y),
            line_h,
            TextAlign::Left,
            None,
            window,
            cx,
        );
        truncated_shaped.width
    } else {
        let name_only = &title.text[..title.name_len];
        let run = TextRun {
            len: name_only.len(),
            font: code_font.clone().bold(),
            color: faded_title_color,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let name_shaped = window.text_system().shape_line(
            SharedString::from(name_only.to_string()),
            header_font_size,
            &[run],
            None,
        );
        let _ = name_shaped.paint(
            point(title_x, origin_y),
            line_h,
            TextAlign::Left,
            None,
            window,
            cx,
        );
        name_shaped.width
    };

    if is_dirty {
        let mut dot_color: gpui::Hsla = theme.cursor.into();
        dot_color.a *= text_alpha;
        let dot_size = px(6.0 * scale);
        let max_dot_x = (origin_x + width - right_reserved - px(8.0)).max(title_x);
        let dot_x = (title_x + painted_title_w + px(8.0)).min(max_dot_x);
        let dot_bounds = Bounds::new(
            point(dot_x, origin_y + (line_h - dot_size) * 0.5),
            size(dot_size, dot_size),
        );
        let mut dot_quad = fill(dot_bounds, dot_color);
        dot_quad.corner_radii = (3.0 * scale).into();
        window.paint_quad(dot_quad);
    }

    if let Some(stats_entry) = stats {
        let min_stats_x = title_x + name_width + px(if can_preview { 34.0 } else { 8.0 });
        let right_x = origin_x + width - px(layout.stats_right_offset) - stats_entry.shaped.width;
        if right_x >= min_stats_x {
            if text_alpha >= 0.999 {
                let _ = stats_entry.shaped.paint(
                    point(right_x, origin_y),
                    line_h,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            } else if let Some(faded_stats) = shape_stats_line(
                stats_entry.additions,
                stats_entry.deletions,
                text_alpha,
                code_font,
                theme,
                window,
            ) {
                let _ = faded_stats.paint(
                    point(right_x, origin_y),
                    line_h,
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );
            }
        }
    }

    if let Some(center_right) = layout.preview_center_right
        && width > title_offset_x + px(center_right + 12.0)
    {
        let center = point(origin_x + width - px(center_right), origin_y + line_h * 0.5);
        if is_preview_hovered {
            let mut hover_bg: gpui::Hsla = theme.fg_muted.into();
            hover_bg.a = 0.16 * text_alpha;
            let pill_half = px(9.0 * scale);
            let pill_size = px(18.0 * scale);
            let pill_bounds = Bounds::new(
                point(center.x - pill_half, center.y - pill_half),
                size(pill_size, pill_size),
            );
            let mut hover_quad = fill(pill_bounds, hover_bg);
            hover_quad.corner_radii = (4.0 * scale).into();
            window.paint_quad(hover_quad);
        }
        let mut icon_color: gpui::Hsla = if is_preview_hovered {
            theme.fg_primary.into()
        } else {
            theme.fg_muted.into()
        };
        icon_color.a *= text_alpha;
        paint_preview_icon(center, aera_ui::icon_scale(), icon_color, window);
    }

    if let Some(center_right) = layout.close_center_right
        && width > title_offset_x + px(CLOSE_BTN_HIT_LEFT)
    {
        let center = point(origin_x + width - px(center_right), origin_y + line_h * 0.5);
        if is_close_hovered {
            let mut hover_bg: gpui::Hsla = theme.fg_muted.into();
            hover_bg.a = 0.16 * text_alpha;
            let pill_half = px(9.0 * scale);
            let pill_size = px(18.0 * scale);
            let pill_bounds = Bounds::new(
                point(center.x - pill_half, center.y - pill_half),
                size(pill_size, pill_size),
            );
            let mut hover_quad = fill(pill_bounds, hover_bg);
            hover_quad.corner_radii = (4.0 * scale).into();
            window.paint_quad(hover_quad);
        }
        let mut icon_color: gpui::Hsla = if is_close_hovered {
            theme.fg_primary.into()
        } else {
            theme.fg_muted.into()
        };
        icon_color.a *= text_alpha;
        paint_close_icon(center, aera_ui::icon_scale(), icon_color, window);
    }
}

pub(super) fn paint_close_icon(
    center: Point<Pixels>,
    scale: f32,
    color: gpui::Hsla,
    window: &mut Window,
) {
    let r = px(3.5 * scale);
    let mut builder = PathBuilder::stroke(px(1.3 * scale));
    builder.move_to(point(center.x - r, center.y - r));
    builder.line_to(point(center.x + r, center.y + r));
    builder.move_to(point(center.x + r, center.y - r));
    builder.line_to(point(center.x - r, center.y + r));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

pub(super) fn paint_preview_icon(
    center: Point<Pixels>,
    scale: f32,
    color: gpui::Hsla,
    window: &mut Window,
) {
    let half_w = 5.4_f32 * scale;
    let half_h = 3.2_f32 * scale;
    let steps = 10usize;
    let mut outline = PathBuilder::stroke(px(1.2 * scale));
    for i in 0..=steps {
        let t = -1.0 + 2.0 * (i as f32 / steps as f32);
        let x = half_w * t;
        let y = -half_h * (1.0 - t * t);
        let pt = point(center.x + px(x), center.y + px(y));
        if i == 0 {
            outline.move_to(pt);
        } else {
            outline.line_to(pt);
        }
    }
    for i in 1..=steps {
        let t = 1.0 - 2.0 * (i as f32 / steps as f32);
        let x = half_w * t;
        let y = half_h * (1.0 - t * t);
        outline.line_to(point(center.x + px(x), center.y + px(y)));
    }
    if let Ok(path) = outline.build() {
        window.paint_path(path, color);
    }

    let radius = 1.5_f32 * scale;
    let mut pupil = PathBuilder::stroke(px(1.15 * scale));
    for i in 0..=12 {
        let angle = (i as f32 / 12.0) * std::f32::consts::TAU;
        let pt = point(
            center.x + px(radius * angle.cos()),
            center.y + px(radius * angle.sin()),
        );
        if i == 0 {
            pupil.move_to(pt);
        } else {
            pupil.line_to(pt);
        }
    }
    if let Ok(path) = pupil.build() {
        window.paint_path(path, color);
    }
}

pub(super) fn sticky_header_state(
    display_map: &DisplayMap,
    current_scroll: f64,
    line_height: f32,
    header_height: f32,
) -> Option<(usize, f32)> {
    let first_visible = display_map.line_at_y(current_scroll, line_height, header_height);
    let first_loc_idx = display_map.excerpt_index_for_display_line(first_visible)?;
    let header_loc_idx = (0..=first_loc_idx)
        .rev()
        .find(|&idx| display_map.excerpt_locations[idx].has_header)?;
    let header_loc = &display_map.excerpt_locations[header_loc_idx];
    let header_top =
        display_map.y_for_line(header_loc.display_range.start, line_height, header_height);
    if current_scroll <= header_top + 0.001 {
        return None;
    }

    let mut sticky_offset_y = 0.0_f32;
    if let Some(next_loc) = display_map
        .excerpt_locations
        .iter()
        .skip(first_loc_idx + 1)
        .find(|loc| loc.has_header)
    {
        let next_header_top =
            display_map.y_for_line(next_loc.display_range.start, line_height, header_height)
                - current_scroll;
        if next_header_top < f64::from(header_height) {
            sticky_offset_y = next_header_top as f32 - header_height;
        }
    }
    Some((header_loc.excerpt_index, sticky_offset_y))
}

#[inline]
pub(super) fn sticky_stats_width(cache: &ShapeCache, excerpt_idx: usize, version: u64) -> f32 {
    cache
        .sticky_cache
        .as_ref()
        .filter(|s| s.version == version && s.excerpt_idx == excerpt_idx)
        .and_then(|s| s.stats.as_ref())
        .map_or(0.0, |st| f32::from(st.shaped.width))
}

#[inline]
pub(super) fn header_stats_width(cache: &ShapeCache, line_idx: usize, version: u64) -> f32 {
    match cache.get(line_idx, version) {
        Some(CachedLine::Header(header)) => header
            .stats
            .as_ref()
            .map_or(0.0, |st| f32::from(st.shaped.width)),
        _ => 0.0,
    }
}

pub(super) fn hit_test_header_action_button(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    current_scroll: f64,
    line_height: f32,
    header_height: f32,
    display_map: &DisplayMap,
    cache: &ShapeCache,
) -> Option<(HeaderAction, SharedString)> {
    let rel_right = f32::from((bounds.origin.x + bounds.size.width) - pos.x);
    let rel_y = f32::from(pos.y - bounds.origin.y);
    let version = display_map.multi_buffer.version;
    if let Some((target_excerpt, sticky_offset_y)) =
        sticky_header_state(display_map, current_scroll, line_height, header_height)
        && rel_y >= sticky_offset_y
        && rel_y < sticky_offset_y + header_height
    {
        let excerpt = &display_map.multi_buffer.excerpts[target_excerpt];
        let can_close = excerpt.file_status == FileDiffStatus::Unmodified;
        let can_preview = can_preview_excerpt(&excerpt.file_path, excerpt.file_status);
        let stats_w = sticky_stats_width(cache, target_excerpt, version);
        return hit_test_header_action_x(rel_right, can_close, can_preview, stats_w)
            .map(|act| (act, SharedString::from(excerpt.file_path.to_string())));
    }

    if rel_y >= 0.0 {
        let line_idx = display_map.line_at_y(
            current_scroll + f64::from(rel_y),
            line_height,
            header_height,
        );
        if let Some(loc_idx) = display_map.excerpt_index_for_display_line(line_idx)
            && let Some(loc) = display_map.excerpt_locations.get(loc_idx)
            && loc.has_header
            && line_idx == loc.display_range.start
        {
            let excerpt = &display_map.multi_buffer.excerpts[loc.excerpt_index];
            let can_close = excerpt.file_status == FileDiffStatus::Unmodified;
            let can_preview = can_preview_excerpt(&excerpt.file_path, excerpt.file_status);
            let stats_w = header_stats_width(cache, line_idx, version);
            return hit_test_header_action_x(rel_right, can_close, can_preview, stats_w)
                .map(|act| (act, SharedString::from(excerpt.file_path.to_string())));
        }
    }

    None
}

pub(super) fn paint_expand_icon(
    center: Point<Pixels>,
    direction: ExpandDirection,
    color: gpui::Hsla,
    window: &mut Window,
) {
    let s = aera_ui::rem_scale(window);
    let mut builder = PathBuilder::stroke(px(1.35 * s));
    match direction {
        ExpandDirection::Up => {
            builder.move_to(point(center.x - px(4.0 * s), center.y - px(5.0 * s)));
            builder.line_to(point(center.x + px(4.0 * s), center.y - px(5.0 * s)));
            builder.move_to(point(center.x, center.y + px(4.6 * s)));
            builder.line_to(point(center.x, center.y - px(2.2 * s)));
            builder.move_to(point(center.x - px(3.5 * s), center.y + px(1.3 * s)));
            builder.line_to(point(center.x, center.y - px(2.2 * s)));
            builder.line_to(point(center.x + px(3.5 * s), center.y + px(1.3 * s)));
        }
        ExpandDirection::Down => {
            builder.move_to(point(center.x - px(4.0 * s), center.y + px(5.0 * s)));
            builder.line_to(point(center.x + px(4.0 * s), center.y + px(5.0 * s)));
            builder.move_to(point(center.x, center.y - px(4.6 * s)));
            builder.line_to(point(center.x, center.y + px(2.2 * s)));
            builder.move_to(point(center.x - px(3.5 * s), center.y - px(1.3 * s)));
            builder.line_to(point(center.x, center.y + px(2.2 * s)));
            builder.line_to(point(center.x + px(3.5 * s), center.y - px(1.3 * s)));
        }
        ExpandDirection::UpAndDown => {
            builder.move_to(point(center.x - px(3.5 * s), center.y - px(1.6 * s)));
            builder.line_to(point(center.x, center.y - px(5.1 * s)));
            builder.line_to(point(center.x + px(3.5 * s), center.y - px(1.6 * s)));
            builder.move_to(point(center.x - px(3.5 * s), center.y + px(1.6 * s)));
            builder.line_to(point(center.x, center.y + px(5.1 * s)));
            builder.line_to(point(center.x + px(3.5 * s), center.y + px(1.6 * s)));
        }
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn hit_test_code_position(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    current_scroll: f64,
    current_scroll_x: f64,
    display_map: &DisplayMap,
    cache: &mut ShapeCache,
    theme: &MultiBufferTheme,
    window: &mut Window,
    prefer_down: bool,
) -> Option<DisplayPoint> {
    let total_lines = display_map.total_display_lines();
    if total_lines == 0 {
        return None;
    }

    let rel_y = f32::from(pos.y - bounds.origin.y).max(0.0);
    let clamped = display_map.line_at_y(
        current_scroll + f64::from(rel_y),
        theme.line_height,
        theme.header_height(),
    );

    let code_row = find_nearest_code_line(display_map, clamped, prefer_down)?;
    let ResolvedDisplayLine::Code { text, language, .. } =
        display_map.resolve_display_line(code_row)?
    else {
        return None;
    };

    let rel_x = (pos.x
        - (bounds.origin.x + px(GUTTER_WIDTH + CODE_LEFT_PADDING) - px(current_scroll_x as f32)))
    .max(px(0.0));
    let version = display_map.multi_buffer.version;

    let col = if let Some(CachedLine::Code(code)) = cache.get(code_row, version) {
        code.text.closest_index_for_x(rel_x)
    } else {
        let mut code_font = font(CODE_FONT);
        code_font.weight = theme.font_weight;
        let (shaped, _) = shape_code_text(
            text,
            language,
            aera_syntax::LexerState::Normal,
            &code_font,
            theme,
            window,
        );
        shaped.closest_index_for_x(rel_x)
    };

    Some(DisplayPoint::new(code_row, clamp_char_boundary(text, col)))
}

pub(super) fn find_nearest_code_line(
    display_map: &DisplayMap,
    row: usize,
    prefer_down: bool,
) -> Option<usize> {
    let total = display_map.total_display_lines();
    if total == 0 {
        return None;
    }
    let clamped = row.min(total - 1);
    let is_code = |idx: usize| {
        matches!(
            display_map.resolve_display_line(idx),
            Some(ResolvedDisplayLine::Code { .. })
        )
    };
    if is_code(clamped) {
        return Some(clamped);
    }
    if prefer_down {
        ((clamped + 1)..total)
            .find(|&i| is_code(i))
            .or_else(|| (0..clamped).rev().find(|&i| is_code(i)))
    } else {
        (0..clamped)
            .rev()
            .find(|&i| is_code(i))
            .or_else(|| ((clamped + 1)..total).find(|&i| is_code(i)))
    }
}

/// Determines the initial [`aera_syntax::LexerState`] entering `first_row`, reusing
/// [`ShapeCache`] entries for `version` in `O(1)` when available and otherwise scanning
/// backwards up to `MAX_LOOKBACK` lines within the current excerpt.
pub(super) fn initial_lexer_state_for_row(
    display_map: &DisplayMap,
    cache: &ShapeCache,
    version: u64,
    first_row: usize,
) -> aera_syntax::LexerState {
    const MAX_LOOKBACK: usize = 512;
    if let Some(CachedLine::Code(code)) = cache.get(first_row, version) {
        return code.start_lex_state;
    }
    let mut start = first_row;
    let floor = first_row.saturating_sub(MAX_LOOKBACK);
    let mut base_state = aera_syntax::LexerState::Normal;
    while start > floor {
        let prev = start - 1;
        match cache.get(prev, version) {
            Some(CachedLine::Code(code)) => {
                base_state = code.end_lex_state;
                break;
            }
            Some(CachedLine::InlineQuote { .. }) => start = prev,
            Some(CachedLine::Header(_) | CachedLine::FoldGap { .. }) => break,
            None => match display_map.resolve_display_line(prev) {
                Some(
                    ResolvedDisplayLine::Code { .. } | ResolvedDisplayLine::InlineQuote { .. },
                ) => {
                    start = prev;
                }
                _ => break,
            },
        }
    }
    let mut state = base_state;
    for row in start..first_row {
        if let Some(ResolvedDisplayLine::Code {
            diff_kind,
            text,
            language,
            ..
        }) = display_map.resolve_display_line(row)
            && !matches!(diff_kind, DiffLineKind::Deleted)
        {
            state = SyntaxHighlighter::advance_state(text, language, state);
        }
    }
    state
}

pub(super) fn shape_code_text(
    text: &str,
    language: &'static str,
    lex_state: aera_syntax::LexerState,
    code_font: &gpui::Font,
    theme: &MultiBufferTheme,
    window: &mut Window,
) -> (ShapedLine, aera_syntax::LexerState) {
    let mut runs = Vec::new();
    let next_state = if text.is_empty() {
        runs.push(TextRun {
            len: 0,
            font: code_font.clone(),
            color: theme.fg_primary.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
        lex_state
    } else {
        SyntaxHighlighter::for_each_token(text, language, lex_state, |range, token_type| {
            if range.is_empty() {
                return;
            }
            let token_color = match token_type {
                TokenType::Keyword => theme.syn_keyword,
                TokenType::Type => theme.syn_type,
                TokenType::Function => theme.syn_function,
                TokenType::String => theme.syn_string,
                TokenType::Number => theme.syn_number,
                TokenType::Comment => theme.syn_comment,
                TokenType::Property => theme.syn_property,
                TokenType::Operator => theme.syn_operator,
                TokenType::Punctuation => theme.syn_punctuation,
                TokenType::Plain => theme.fg_primary,
            };
            runs.push(TextRun {
                len: range.len(),
                font: match token_type {
                    TokenType::Keyword => code_font.clone().bold(),
                    _ => code_font.clone(),
                },
                color: token_color.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        })
    };
    let shaped = window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(theme.font_size),
        &runs,
        None,
    );
    (shaped, next_state)
}
