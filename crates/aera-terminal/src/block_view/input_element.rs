use super::*;

#[derive(Clone, Copy)]
struct InputMetrics {
    font_size: f32,
    line_h: f32,
    max_h: f32,
    caret_h: f32,
    caret_y_off: f32,
}

impl InputMetrics {
    fn from_font_size(font_size: f32) -> Self {
        let fs = if font_size.is_finite() {
            font_size.clamp(6.0, 48.0)
        } else {
            crate::block_element::FONT_SIZE
        };
        let line_h = (fs * 1.5).round().max(14.0);
        let max_h = (line_h * 7.5).min(300.0);
        let caret_h = (fs * 1.18).round().max(10.0).min(line_h);
        let caret_y_off = ((line_h - caret_h) * 0.5).max(0.0);
        Self {
            font_size: fs,
            line_h,
            max_h,
            caret_h,
            caret_y_off,
        }
    }
}

pub(super) struct TerminalInputElement<V: 'static> {
    pub(super) view: Entity<V>,
    pub(super) theme: TerminalTheme,
    pub(super) input_focus: FocusHandle,
    pub(super) is_focused: bool,
    pub(super) placeholder: String,
    pub(super) get_view_state: fn(&V) -> Option<&BlockViewState>,
    pub(super) get_view_state_mut: fn(&mut V) -> Option<&mut BlockViewState>,
}

fn input_line_offsets(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for part in text.split('\n') {
        let end = start + part.len();
        out.push((start, end));
        start = end + 1;
    }
    out
}

fn hit_test_input_pos(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    text: &str,
    scroll_y: f32,
    scroll_x: f32,
    line_h: f32,
    shaped_lines: &[ShapedLine],
) -> usize {
    let offsets = input_line_offsets(text);
    if offsets.is_empty() {
        return 0;
    }
    let rel_y = f32::from(pos.y - bounds.origin.y) + scroll_y;
    let line_idx =
        clamp_finite_f32((rel_y / line_h).floor(), 0.0, (offsets.len() - 1) as f32) as usize;
    let (start, end) = offsets[line_idx];
    let rel_x = (pos.x - bounds.origin.x + px(scroll_x)).max(px(0.0));
    let col = shaped_lines
        .get(line_idx)
        .map_or(0, |s| s.closest_index_for_x(rel_x));
    clamp_char_boundary(&text[start..end], col) + start
}

impl<V: 'static> Element for TerminalInputElement<V> {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let (line_count, metrics) = {
            let v = self.view.read(cx);
            (self.get_view_state)(v).map_or(
                (
                    1,
                    InputMetrics::from_font_size(crate::block_element::FONT_SIZE),
                ),
                |s| {
                    (
                        s.input_text.split('\n').count().max(1),
                        InputMetrics::from_font_size(s.scroll_state.font_size),
                    )
                },
            )
        };
        let height = (line_count as f32 * metrics.line_h).min(metrics.max_h);
        let style = gpui::Style {
            size: gpui::Size {
                width: gpui::relative(1.0).into(),
                height: px(height).into(),
            },
            ..Default::default()
        };
        (window.request_layout(style, None, cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        _cx: &mut App,
    ) -> Self::PrepaintState {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let get_view_state = self.get_view_state;
        let get_view_state_mut = self.get_view_state_mut;
        let theme = self.theme;
        let mut term_font = aera_ui::monospace_font();

        let (
            input_text,
            cursor_pos,
            sel_range,
            raw_scroll_y,
            raw_scroll_x,
            ensure_cursor,
            metrics,
            font_weight,
        ) = {
            let v = self.view.read(cx);
            let Some(state) = get_view_state(v) else {
                return;
            };
            (
                state.input_text.clone(),
                state.cursor_pos.min(state.input_text.len()),
                state.input_selection_range(),
                state.input_scroll_y,
                state.input_scroll_x,
                state.ensure_input_cursor_visible,
                InputMetrics::from_font_size(state.scroll_state.font_size),
                state.scroll_state.font_weight,
            )
        };
        term_font.weight = font_weight;

        let offsets = input_line_offsets(&input_text);
        let total_h = offsets.len() as f32 * metrics.line_h;
        let vp_h = f32::from(bounds.size.height);
        let vp_w = f32::from(bounds.size.width).max(1.0);
        let max_scroll = (total_h - vp_h).max(0.0);

        let shaped_lines: Vec<ShapedLine> = offsets
            .iter()
            .map(|&(s, e)| {
                let slice = &input_text[s..e];
                let run = TextRun {
                    len: slice.len(),
                    font: term_font.clone(),
                    color: theme.foreground.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window.text_system().shape_line(
                    SharedString::from(slice.to_owned()),
                    px(metrics.font_size),
                    &[run],
                    None,
                )
            })
            .collect();

        let max_line_w = shaped_lines
            .iter()
            .map(|s| f32::from(s.width))
            .fold(0.0_f32, f32::max);
        let max_scroll = if max_scroll.is_finite() {
            max_scroll.max(0.0)
        } else {
            0.0
        };
        let max_scroll_x = if max_line_w.is_finite() && vp_w.is_finite() {
            (max_line_w + 6.0 - vp_w).max(0.0)
        } else {
            0.0
        };

        let mut scroll_y = clamp_finite_f32(raw_scroll_y, 0.0, max_scroll);
        let mut scroll_x = clamp_finite_f32(raw_scroll_x, 0.0, max_scroll_x);

        if ensure_cursor
            && let Some((c_line_idx, &(l_start, _))) = offsets
                .iter()
                .enumerate()
                .find(|&(_, &(s, e))| cursor_pos >= s && cursor_pos <= e)
        {
            let c_top = c_line_idx as f32 * metrics.line_h;
            let c_bot = c_top + metrics.line_h;
            if c_top < scroll_y {
                scroll_y = c_top;
            } else if c_bot > scroll_y + vp_h {
                scroll_y = clamp_finite_f32(c_bot - vp_h, 0.0, max_scroll);
            }

            if let Some(shaped) = shaped_lines.get(c_line_idx) {
                let cx_px = f32::from(shaped.x_for_index(cursor_pos - l_start));
                if cx_px < scroll_x + 4.0 {
                    scroll_x = (cx_px - 8.0).max(0.0);
                } else if cx_px + 4.0 > scroll_x + vp_w {
                    scroll_x = clamp_finite_f32(cx_px + 8.0 - vp_w, 0.0, max_scroll_x);
                }
            }
        }

        if ensure_cursor
            || (scroll_y - raw_scroll_y).abs() > 0.01
            || (scroll_x - raw_scroll_x).abs() > 0.01
        {
            self.view.update(cx, |this, _| {
                if let Some(state) = get_view_state_mut(this) {
                    state.input_scroll_y = scroll_y;
                    state.input_scroll_x = scroll_x;
                    state.ensure_input_cursor_visible = false;
                }
            });
        }

        // Scroll wheel for tall or wide multiline input
        let view_scroll = self.view.clone();
        let scroll_hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || (max_scroll <= 0.0 && max_scroll_x <= 0.0)
                || !scroll_hitbox.should_handle_scroll(window)
            {
                return;
            }
            let (mut dx, mut dy) = match event.delta {
                ScrollDelta::Pixels(pt) => (f32::from(pt.x), f32::from(pt.y)),
                ScrollDelta::Lines(pt) => (pt.x * 24.0, pt.y * metrics.line_h * 2.0),
                ScrollDelta::Pages(pt) => (pt.x * vp_w, pt.y * vp_h),
            };
            if !dx.is_finite() {
                dx = 0.0;
            }
            if !dy.is_finite() {
                dy = 0.0;
            }
            if event.modifiers.shift && dx == 0.0 && dy != 0.0 {
                dx = dy;
                dy = 0.0;
            }
            if (dy.abs() < 0.01 || max_scroll <= 0.0) && (dx.abs() < 0.01 || max_scroll_x <= 0.0) {
                return;
            }
            view_scroll.update(cx, |this, cx| {
                if let Some(state) = get_view_state_mut(this) {
                    if max_scroll > 0.0 && dy.abs() >= 0.01 {
                        state.input_scroll_y =
                            clamp_finite_f32(state.input_scroll_y - dy, 0.0, max_scroll);
                    }
                    if max_scroll_x > 0.0 && dx.abs() >= 0.01 {
                        state.input_scroll_x =
                            clamp_finite_f32(state.input_scroll_x - dx, 0.0, max_scroll_x);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }
            });
        });

        // Mouse down: focus, place cursor, double-click word, triple-click line, shift+click
        let view_down = self.view.clone();
        let down_hitbox = hitbox.clone();
        let focus_down = self.input_focus.clone();
        let shaped_down = shaped_lines.clone();
        let text_down = input_text.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !down_hitbox.is_hovered(window)
            {
                return;
            }
            window.focus(&focus_down, cx);
            let idx = hit_test_input_pos(
                event.position,
                bounds,
                &text_down,
                scroll_y,
                scroll_x,
                metrics.line_h,
                &shaped_down,
            );
            view_down.update(cx, |this, cx| {
                let Some(state) = get_view_state_mut(this) else {
                    return;
                };
                state.scroll_state.output_selection_armed = false;
                let idx = clamp_char_boundary(&state.input_text, idx);
                let line_start = state.input_text[..idx].rfind('\n').map_or(0, |i| i + 1);
                let line_end = state.input_text[idx..]
                    .find('\n')
                    .map_or(state.input_text.len(), |i| idx + i);
                match event.click_count {
                    2 => {
                        let rel_range = word_range_at(
                            &state.input_text[line_start..line_end],
                            idx - line_start,
                        );
                        let base_start = line_start + rel_range.start;
                        let base_end = line_start + rel_range.end;
                        state.selection_anchor = Some(base_start);
                        state.cursor_pos = base_end;
                        state.input_selection_mode = InputSelectionMode::Word {
                            base_start,
                            base_end,
                        };
                    }
                    n if n >= 3 => {
                        state.selection_anchor = Some(line_start);
                        state.cursor_pos = line_end;
                        state.input_selection_mode = InputSelectionMode::Line {
                            base_start: line_start,
                            base_end: line_end,
                        };
                    }
                    _ => {
                        state.input_selection_mode = InputSelectionMode::Char;
                        if event.modifiers.shift {
                            if state.selection_anchor.is_none() {
                                state.selection_anchor = Some(state.cursor_pos);
                            }
                        } else {
                            state.selection_anchor = None;
                        }
                        state.cursor_pos = idx;
                    }
                }
                state.goal_col = None;
                state.is_selecting_input = true;
                cx.notify();
                cx.stop_propagation();
            });
        });

        // Mouse move: drag selection
        let view_move = self.view.clone();
        let shaped_move = shaped_lines.clone();
        let text_move = input_text.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let is_selecting = {
                let v = view_move.read(cx);
                get_view_state(v).is_some_and(|s| s.is_selecting_input)
            };
            if !is_selecting {
                return;
            }
            if !event.dragging() {
                view_move.update(cx, |this, cx| {
                    if let Some(state) = get_view_state_mut(this) {
                        state.is_selecting_input = false;
                        cx.notify();
                    }
                });
                return;
            }
            let idx = hit_test_input_pos(
                event.position,
                bounds,
                &text_move,
                scroll_y,
                scroll_x,
                metrics.line_h,
                &shaped_move,
            );
            view_move.update(cx, |this, cx| {
                let Some(state) = get_view_state_mut(this) else {
                    return;
                };
                let idx = clamp_char_boundary(&state.input_text, idx);
                match state.input_selection_mode {
                    InputSelectionMode::Char => {
                        if state.selection_anchor.is_none() {
                            let cur = clamp_char_boundary(&state.input_text, state.cursor_pos);
                            state.selection_anchor = Some(cur);
                        }
                        state.cursor_pos = idx;
                    }
                    InputSelectionMode::Word {
                        base_start,
                        base_end,
                    } => {
                        let base_start = clamp_char_boundary(&state.input_text, base_start);
                        let base_end = clamp_char_boundary(&state.input_text, base_end);
                        let line_start = state.input_text[..idx].rfind('\n').map_or(0, |i| i + 1);
                        let line_end = state.input_text[idx..]
                            .find('\n')
                            .map_or(state.input_text.len(), |i| idx + i);
                        let rel = word_range_at(
                            &state.input_text[line_start..line_end],
                            idx - line_start,
                        );
                        let w_start = line_start + rel.start;
                        let w_end = line_start + rel.end;
                        if idx < base_start {
                            state.selection_anchor = Some(base_end);
                            state.cursor_pos = w_start;
                        } else {
                            state.selection_anchor = Some(base_start);
                            state.cursor_pos = w_end.max(base_end);
                        }
                    }
                    InputSelectionMode::Line {
                        base_start,
                        base_end,
                    } => {
                        let base_start = clamp_char_boundary(&state.input_text, base_start);
                        let base_end = clamp_char_boundary(&state.input_text, base_end);
                        let line_start = state.input_text[..idx].rfind('\n').map_or(0, |i| i + 1);
                        let line_end = state.input_text[idx..]
                            .find('\n')
                            .map_or(state.input_text.len(), |i| idx + i);
                        if idx < base_start {
                            state.selection_anchor = Some(base_end);
                            state.cursor_pos = line_start;
                        } else {
                            state.selection_anchor = Some(base_start);
                            state.cursor_pos = line_end.max(base_end);
                        }
                    }
                }
                state.goal_col = None;
                cx.notify();
                cx.stop_propagation();
            });
        });

        // Mouse up: end drag
        let view_up = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                view_up.update(cx, |this, cx| {
                    if let Some(state) = get_view_state_mut(this)
                        && state.is_selecting_input
                    {
                        state.is_selecting_input = false;
                        cx.notify();
                    }
                });
            }
        });

        // Paint clipped input lines, selection, placeholder, and caret
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if input_text.is_empty() {
                if !self.placeholder.is_empty() {
                    let run = TextRun {
                        len: self.placeholder.len(),
                        font: term_font.clone(),
                        color: theme.gutter_foreground.into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let ph_shaped = window.text_system().shape_line(
                        SharedString::from(self.placeholder.clone()),
                        px(metrics.font_size),
                        &[run],
                        None,
                    );
                    let _ = ph_shaped.paint(
                        bounds.origin,
                        px(metrics.line_h),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                if self.is_focused {
                    let mut caret = fill(
                        Bounds::new(
                            point(bounds.origin.x, bounds.origin.y + px(metrics.caret_y_off)),
                            size(px(1.5), px(metrics.caret_h)),
                        ),
                        theme.accent,
                    );
                    caret.corner_radii = gpui::Corners::all(px(0.75));
                    window.paint_quad(caret);
                }
                return;
            }

            let scroll_x_px = px(scroll_x);
            for (line_idx, (&(line_start, line_end), shaped)) in
                offsets.iter().zip(shaped_lines.iter()).enumerate()
            {
                let y = bounds.origin.y + px(line_idx as f32 * metrics.line_h - scroll_y);
                if y + px(metrics.line_h) < bounds.origin.y
                    || y > bounds.origin.y + bounds.size.height
                {
                    continue;
                }
                let text_x = bounds.origin.x - scroll_x_px;

                if let Some((sel_s, sel_e)) = sel_range
                    && sel_e >= line_start
                    && sel_s <= line_end
                {
                    let from = sel_s.saturating_sub(line_start).min(line_end - line_start);
                    let to = sel_e.saturating_sub(line_start).min(line_end - line_start);
                    let x1 = shaped.x_for_index(from);
                    let mut x2 = shaped.x_for_index(to);
                    if sel_e > line_end {
                        x2 += px(6.0);
                    }
                    if x2 > x1 {
                        window.paint_quad(fill(
                            Bounds::new(point(text_x + x1, y), size(x2 - x1, px(metrics.line_h))),
                            theme.selection_background,
                        ));
                    }
                }

                let _ = shaped.paint(
                    point(text_x, y),
                    px(metrics.line_h),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );

                if self.is_focused && cursor_pos >= line_start && cursor_pos <= line_end {
                    let cx_px = shaped.x_for_index(cursor_pos - line_start);
                    let mut caret = fill(
                        Bounds::new(
                            point(text_x + cx_px, y + px(metrics.caret_y_off)),
                            size(px(1.5), px(metrics.caret_h)),
                        ),
                        theme.accent,
                    );
                    caret.corner_radii = gpui::Corners::all(px(0.75));
                    window.paint_quad(caret);
                }
            }
        });
    }
}
