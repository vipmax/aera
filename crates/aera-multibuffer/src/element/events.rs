use std::time::{Duration, Instant};

use gpui::{
    App, Bounds, DispatchPhase, Hitbox, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Pixels, ScrollDelta, ScrollEvent, TouchPhase, Window, point, px, size,
};

use super::helpers::{
    header_stats_width, hit_test_code_position, hit_test_header_action_button, sticky_header_state,
    sticky_stats_width,
};
use super::{
    CODE_LEFT_PADDING, DECAY_RATE, DisplayPoint, FileDiffStatus, GESTURE_ACTIVE_TIMEOUT,
    GUTTER_WIDTH, HeaderAction, MIN_THUMB_HEIGHT, MultiBufferElement, MultiBufferPrepaintState,
    ResolvedDisplayLine, SCROLLBAR_FADE_DURATION, SCROLLBAR_IDLE_TIMEOUT, SCROLLBAR_PADDING_RIGHT,
    SCROLLBAR_WIDTH, ScrollAxis, Selection, SelectionMode, VERTICAL_EDGE_RELEASE_DELAY,
    can_preview_excerpt, clamp_finite_f32, clamp_finite_f64, hit_test_header_action_x,
    word_range_at,
};

impl MultiBufferElement {
    pub(super) fn register_mouse_down_handler(
        &self,
        bounds: Bounds<Pixels>,
        prepaint_state: &MultiBufferPrepaintState,
        exact_content_h: f64,
        viewport_h: f64,
        total_content_h: f64,
        window: &mut Window,
    ) {
        let line_height = self.theme.line_height;
        let header_height = self.theme.header_height();
        let view_click = self.view.clone();
        let click_dm = self.display_map.clone();
        let click_theme = self.theme.clone();
        let click_cache = self.cache.clone();
        let click_hitbox = prepaint_state.hitbox.clone();
        let slot_bounds_for_click: Vec<Bounds<Pixels>> =
            prepaint_state.slots.iter().map(|s| s.bounds).collect();

        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !click_hitbox.is_hovered(window)
            {
                return;
            }
            if slot_bounds_for_click
                .iter()
                .any(|b| b.contains(&event.position))
            {
                return;
            }

            let scrollbar_x =
                bounds.origin.x + bounds.size.width - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);
            if total_content_h > viewport_h && event.position.x >= scrollbar_x {
                return;
            }

            let (current_scroll, current_scroll_x) = {
                let v = view_click.read(cx);
                (v.current_scroll_y, v.current_scroll_x)
            };
            let rel_y = f32::from(event.position.y - bounds.origin.y);
            let rel_right = f32::from((bounds.origin.x + bounds.size.width) - event.position.x);

            // Check sticky header first (it overlays the top of the viewport)
            if let Some((target_excerpt, sticky_offset_y)) =
                sticky_header_state(&click_dm, current_scroll, line_height, header_height)
                && rel_y >= sticky_offset_y
                && rel_y < sticky_offset_y + header_height
            {
                let excerpt = &click_dm.multi_buffer.excerpts[target_excerpt];
                let can_close = excerpt.file_status == FileDiffStatus::Unmodified;
                let can_preview = can_preview_excerpt(&excerpt.file_path, excerpt.file_status);
                let stats_w = sticky_stats_width(
                    &click_cache.borrow(),
                    target_excerpt,
                    click_dm.multi_buffer.version,
                );
                let action = hit_test_header_action_x(rel_right, can_close, can_preview, stats_w);
                let file_path = excerpt.file_path.clone();
                view_click.update(cx, |this, cx| match action {
                    Some(HeaderAction::Close) => this.request_close_file(file_path.to_string(), cx),
                    Some(HeaderAction::Preview) => {
                        this.request_preview_markdown(file_path.to_string(), cx);
                    }
                    None => this.toggle_collapse(target_excerpt, cx),
                });
                cx.stop_propagation();
                return;
            }

            // Otherwise check regular visible line under cursor
            if rel_y >= 0.0 {
                let abs_y = current_scroll + f64::from(rel_y);
                let line_idx = click_dm.line_at_y(abs_y, line_height, header_height);
                if let Some(loc_idx) = click_dm.excerpt_index_for_display_line(line_idx)
                    && let Some(loc) = click_dm.excerpt_locations.get(loc_idx)
                    && loc.has_header
                    && line_idx == loc.display_range.start
                {
                    let target_excerpt = loc.excerpt_index;
                    let excerpt = &click_dm.multi_buffer.excerpts[target_excerpt];
                    let can_close = excerpt.file_status == FileDiffStatus::Unmodified;
                    let can_preview = can_preview_excerpt(&excerpt.file_path, excerpt.file_status);
                    let stats_w = header_stats_width(
                        &click_cache.borrow(),
                        line_idx,
                        click_dm.multi_buffer.version,
                    );
                    let action =
                        hit_test_header_action_x(rel_right, can_close, can_preview, stats_w);
                    let file_path = excerpt.file_path.clone();
                    view_click.update(cx, |this, cx| match action {
                        Some(HeaderAction::Close) => {
                            this.request_close_file(file_path.to_string(), cx);
                        }
                        Some(HeaderAction::Preview) => {
                            this.request_preview_markdown(file_path.to_string(), cx);
                        }
                        None => this.toggle_collapse(target_excerpt, cx),
                    });
                    cx.stop_propagation();
                    return;
                }

                if abs_y < exact_content_h {
                    let rel_x = f32::from(event.position.x - bounds.origin.x);
                    let full_expand = event.modifiers.shift || event.modifiers.alt;
                    if let Some(ResolvedDisplayLine::Code {
                        expand_info: Some(expand_info),
                        ..
                    }) = click_dm.resolve_display_line(line_idx)
                        && (0.0..=24.0).contains(&rel_x)
                    {
                        let line_top = click_dm.y_for_line(line_idx, line_height, header_height);
                        let is_up_half = (abs_y - line_top) < f64::from(line_height) * 0.5;
                        view_click.update(cx, |this, cx| {
                            this.expand_from_gutter(
                                line_idx,
                                expand_info,
                                is_up_half,
                                full_expand,
                                cx,
                            );
                        });
                        cx.stop_propagation();
                        return;
                    }
                }
            }

            // Not a header: focus and place cursor / start selection on nearest code line
            let pt = {
                let mut cache_ref = click_cache.borrow_mut();
                hit_test_code_position(
                    event.position,
                    bounds,
                    current_scroll,
                    current_scroll_x,
                    &click_dm,
                    &mut cache_ref,
                    &click_theme,
                    window,
                    true,
                )
            };

            view_click.update(cx, |this, cx| {
                window.focus(&this.focus_handle, cx);
                this.goal_char_col = None;
                this.reset_cursor_blink();

                if let Some(pt) = pt {
                    let line_text = this.code_line_text(pt.row).unwrap_or("");
                    if event.modifiers.shift {
                        let anchor = this.selection.map_or(pt, |s| s.anchor);
                        this.selection = Some(Selection { anchor, head: pt });
                        this.selection_mode = SelectionMode::Char;
                    } else if event.click_count >= 3 {
                        this.selection = Some(Selection {
                            anchor: DisplayPoint::new(pt.row, 0),
                            head: DisplayPoint::new(pt.row, line_text.len()),
                        });
                        this.selection_mode = SelectionMode::Line { base_row: pt.row };
                    } else if event.click_count == 2 {
                        let word = word_range_at(line_text, pt.col);
                        let base_start = DisplayPoint::new(pt.row, word.start);
                        let base_end = DisplayPoint::new(pt.row, word.end);
                        this.selection = Some(Selection {
                            anchor: base_start,
                            head: base_end,
                        });
                        this.selection_mode = SelectionMode::Word {
                            base_start,
                            base_end,
                        };
                    } else {
                        this.selection = Some(Selection::caret(pt));
                        this.selection_mode = SelectionMode::Char;
                    }
                    this.is_selecting = true;
                }
                cx.notify();
                cx.stop_propagation();
            });
        });
    }

    pub(super) fn register_selection_drag_handlers(
        &self,
        bounds: Bounds<Pixels>,
        max_scroll: f64,
        max_scroll_x: f64,
        window: &mut Window,
    ) {
        let line_height = self.theme.line_height;
        let header_height = self.theme.header_height();
        let view_sel_move = self.view.clone();
        let move_dm = self.display_map.clone();
        let move_theme = self.theme.clone();
        let move_cache = self.cache.clone();

        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let (is_selecting, current_scroll, current_scroll_x, anchor_row, mode) = {
                let v = view_sel_move.read(cx);
                (
                    v.is_selecting,
                    v.current_scroll_y,
                    v.current_scroll_x,
                    v.selection.map_or(0, |s| s.anchor.row),
                    v.selection_mode,
                )
            };
            if !is_selecting {
                return;
            }
            if !event.dragging() {
                view_sel_move.update(cx, |this, cx| {
                    this.is_selecting = false;
                    cx.notify();
                });
                return;
            }

            let rel_y = f32::from(event.position.y - bounds.origin.y);
            let raw_line = move_dm.line_at_y(
                current_scroll + f64::from(rel_y),
                line_height,
                header_height,
            );
            let prefer_down = raw_line >= anchor_row;

            let pt = {
                let mut cache_ref = move_cache.borrow_mut();
                hit_test_code_position(
                    event.position,
                    bounds,
                    current_scroll,
                    current_scroll_x,
                    &move_dm,
                    &mut cache_ref,
                    &move_theme,
                    window,
                    prefer_down,
                )
            };

            if let Some(pt) = pt {
                view_sel_move.update(cx, |this, cx| {
                    let line_text = this.code_line_text(pt.row).unwrap_or("");
                    let next_sel = match mode {
                        SelectionMode::Char => Selection {
                            anchor: this.selection.map_or(pt, |s| s.anchor),
                            head: pt,
                        },
                        SelectionMode::Word {
                            base_start,
                            base_end,
                        } => {
                            let word = word_range_at(line_text, pt.col);
                            let w_start = DisplayPoint::new(pt.row, word.start);
                            let w_end = DisplayPoint::new(pt.row, word.end);
                            if pt < base_start {
                                Selection {
                                    anchor: base_end,
                                    head: w_start,
                                }
                            } else {
                                Selection {
                                    anchor: base_start,
                                    head: w_end,
                                }
                            }
                        }
                        SelectionMode::Line { base_row } => {
                            let base_len = this.code_line_text(base_row).map_or(0, str::len);
                            if pt.row < base_row {
                                Selection {
                                    anchor: DisplayPoint::new(base_row, base_len),
                                    head: DisplayPoint::new(pt.row, 0),
                                }
                            } else {
                                Selection {
                                    anchor: DisplayPoint::new(base_row, 0),
                                    head: DisplayPoint::new(pt.row, line_text.len()),
                                }
                            }
                        }
                    };
                    this.selection = Some(next_sel);
                    this.goal_char_col = None;

                    // Gentle auto-scroll when dragging above or below viewport
                    if event.position.y < bounds.origin.y {
                        let overscroll = f64::from(f32::from(bounds.origin.y - event.position.y));
                        let next_scroll = (this.current_scroll_y - overscroll.min(24.0)).max(0.0);
                        this.current_scroll_y = next_scroll;
                        this.target_scroll_y = next_scroll;
                    } else if event.position.y > bounds.origin.y + bounds.size.height {
                        let overscroll = f64::from(f32::from(
                            event.position.y - (bounds.origin.y + bounds.size.height),
                        ));
                        let next_scroll =
                            (this.current_scroll_y + overscroll.min(24.0)).min(max_scroll);
                        this.current_scroll_y = next_scroll;
                        this.target_scroll_y = next_scroll;
                    }

                    let code_left = bounds.origin.x + px(GUTTER_WIDTH + CODE_LEFT_PADDING);
                    if event.position.x < code_left {
                        let overscroll = f64::from(f32::from(code_left - event.position.x));
                        let next_x = (this.current_scroll_x - overscroll.min(24.0)).max(0.0);
                        this.current_scroll_x = next_x;
                        this.target_scroll_x = next_x;
                    } else if event.position.x > bounds.origin.x + bounds.size.width {
                        let overscroll = f64::from(f32::from(
                            event.position.x - (bounds.origin.x + bounds.size.width),
                        ));
                        let next_x =
                            (this.current_scroll_x + overscroll.min(24.0)).min(max_scroll_x);
                        this.current_scroll_x = next_x;
                        this.target_scroll_x = next_x;
                    }

                    cx.notify();
                    cx.stop_propagation();
                });
            }
        });

        let view_sel_up = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                view_sel_up.update(cx, |this, cx| {
                    if this.is_selecting {
                        this.is_selecting = false;
                        cx.notify();
                    }
                });
            }
        });
    }

    pub(super) fn register_hover_handler(
        &self,
        bounds: Bounds<Pixels>,
        prepaint_state: &MultiBufferPrepaintState,
        exact_content_h: f64,
        viewport_h: f64,
        total_content_h: f64,
        window: &mut Window,
    ) {
        let line_height = self.theme.line_height;
        let header_height = self.theme.header_height();
        let view_header_hover = self.view.clone();
        let hover_dm = self.display_map.clone();
        let hover_cache = self.cache.clone();
        let slot_bounds_for_hover: Vec<Bounds<Pixels>> =
            prepaint_state.slots.iter().map(|s| s.bounds).collect();

        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let (current_scroll, is_selecting, is_dragging_sb) = {
                let v = view_header_hover.read(cx);
                (v.current_scroll_y, v.is_selecting, v.is_dragging_scrollbar)
            };
            let scrollbar_x =
                bounds.origin.x + bounds.size.width - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);
            let in_scrollbar = total_content_h > viewport_h && event.position.x >= scrollbar_x;
            let in_slot = slot_bounds_for_hover
                .iter()
                .any(|b| b.contains(&event.position));

            let (hovered_close, hovered_preview, hovered_expand) = if bounds
                .contains(&event.position)
                && !is_selecting
                && !is_dragging_sb
                && !in_scrollbar
                && !in_slot
            {
                let (hc, hp) = {
                    let cache_ref = hover_cache.borrow();
                    match hit_test_header_action_button(
                        event.position,
                        bounds,
                        current_scroll,
                        line_height,
                        header_height,
                        &hover_dm,
                        &cache_ref,
                    ) {
                        Some((HeaderAction::Close, file)) => (Some(file), None),
                        Some((HeaderAction::Preview, file)) => (None, Some(file)),
                        None => (None, None),
                    }
                };
                if hc.is_some() || hp.is_some() {
                    (hc, hp, None)
                } else {
                    let rel_y = f32::from(event.position.y - bounds.origin.y);
                    let rel_x = f32::from(event.position.x - bounds.origin.x);
                    let in_sticky =
                        sticky_header_state(&hover_dm, current_scroll, line_height, header_height)
                            .is_some_and(|(_, sticky_offset_y)| {
                                rel_y >= sticky_offset_y && rel_y < sticky_offset_y + header_height
                            });
                    let abs_y = current_scroll + f64::from(rel_y);
                    if !in_sticky && rel_y >= 0.0 && abs_y < exact_content_h {
                        let line_idx = hover_dm.line_at_y(abs_y, line_height, header_height);
                        if matches!(
                            hover_dm.resolve_display_line(line_idx),
                            Some(ResolvedDisplayLine::Code {
                                expand_info: Some(_),
                                ..
                            })
                        ) && (0.0..=24.0).contains(&rel_x)
                        {
                            (None, None, Some(line_idx))
                        } else {
                            (None, None, None)
                        }
                    } else {
                        (None, None, None)
                    }
                }
            } else {
                (None, None, None)
            };
            let (prev_close, prev_preview, prev_expand) = {
                let v = view_header_hover.read(cx);
                (
                    v.hovered_close_file.clone(),
                    v.hovered_preview_file.clone(),
                    v.hovered_expand_line,
                )
            };
            if prev_close != hovered_close
                || prev_preview != hovered_preview
                || prev_expand != hovered_expand
            {
                view_header_hover.update(cx, |this, cx| {
                    this.hovered_close_file = hovered_close;
                    this.hovered_preview_file = hovered_preview;
                    this.hovered_expand_line = hovered_expand;
                    cx.notify();
                });
            }
        });
    }

    pub(super) fn register_scroll_handler(
        &self,
        hitbox: &Hitbox,
        viewport_w: f64,
        viewport_h: f64,
        max_scroll: f64,
        max_scroll_x: f64,
        window: &mut Window,
    ) {
        let line_height = self.theme.line_height;
        let view_handle = self.view.clone();
        let event_hitbox = hitbox.clone();

        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && event_hitbox.should_handle_scroll(window) {
                let is_pixel_delta = matches!(event.delta, ScrollDelta::Pixels(_));
                let (mut delta_x, mut delta_y) = match event.delta {
                    ScrollDelta::Pixels(pt) => {
                        (f64::from(f32::from(pt.x)), f64::from(f32::from(pt.y)))
                    }
                    ScrollDelta::Lines(pt) => (
                        f64::from(pt.x * line_height * 3.0),
                        f64::from(pt.y * line_height * 3.0),
                    ),
                    ScrollDelta::Pages(pt) => {
                        (f64::from(pt.x) * viewport_w, f64::from(pt.y) * viewport_h)
                    }
                };

                if !delta_x.is_finite() {
                    delta_x = 0.0;
                }
                if !delta_y.is_finite() {
                    delta_y = 0.0;
                }

                if event.modifiers.shift && delta_x == 0.0 && delta_y != 0.0 {
                    delta_x = delta_y;
                    delta_y = 0.0;
                }

                let is_started = matches!(event.touch_phase, TouchPhase::Started);
                let is_ended = matches!(event.touch_phase, TouchPhase::Ended);

                if delta_x != 0.0 || delta_y != 0.0 || is_started || is_ended {
                    view_handle.update(cx, |this, cx| {
                        let now = Instant::now();
                        if is_started
                            || this
                                .last_event_time
                                .is_none_or(|t| now.duration_since(t) > GESTURE_ACTIVE_TIMEOUT)
                        {
                            this.locked_scroll_axis = None;
                        }

                        if delta_x != 0.0 || delta_y != 0.0 {
                            let axis = *this.locked_scroll_axis.get_or_insert_with(|| {
                                if delta_x.abs() > delta_y.abs() * 1.2 {
                                    ScrollAxis::Horizontal
                                } else {
                                    ScrollAxis::Vertical
                                }
                            });
                            match axis {
                                ScrollAxis::Horizontal => delta_y = 0.0,
                                ScrollAxis::Vertical => delta_x = 0.0,
                            }
                        }

                        if is_ended {
                            this.locked_scroll_axis = None;
                        }

                        let is_new_vertical_gesture = is_started
                            || this.last_vertical_scroll_event.is_none_or(|t| {
                                now.saturating_duration_since(t) > VERTICAL_EDGE_RELEASE_DELAY
                            });
                        if is_new_vertical_gesture {
                            this.vertical_gesture_locked = false;
                        }

                        if delta_y != 0.0
                            && this
                                .defer_vertical_scroll
                                .as_ref()
                                .is_some_and(|defer| defer(event))
                        {
                            delta_y = 0.0;
                        }

                        let next_target_y =
                            clamp_finite_f64(this.target_scroll_y - delta_y, 0.0, max_scroll);
                        let moved_y = (next_target_y - this.target_scroll_y).abs() > 1e-4;
                        let next_target_x =
                            clamp_finite_f64(this.target_scroll_x - delta_x, 0.0, max_scroll_x);
                        let moved_x = (next_target_x - this.target_scroll_x).abs() > 1e-4;

                        let is_embedded = this.defer_vertical_scroll.is_some();
                        let recently_moved_y = this.last_vertical_scroll_move.is_some_and(|t| {
                            now.saturating_duration_since(t) <= VERTICAL_EDGE_RELEASE_DELAY
                        });
                        let absorb_edge_momentum = this.vertical_gesture_locked || recently_moved_y;

                        let can_scroll_y = delta_y != 0.0
                            && max_scroll > 0.0
                            && (!is_embedded || moved_y || absorb_edge_momentum);
                        let can_scroll_x = delta_x != 0.0 && max_scroll_x > 0.0;
                        if !can_scroll_y && !can_scroll_x {
                            return;
                        }

                        this.last_event_time = Some(now);
                        if can_scroll_y {
                            this.last_vertical_scroll_event = Some(now);
                            if moved_y {
                                this.vertical_gesture_locked = true;
                                this.last_vertical_scroll_move = Some(now);
                                this.last_scroll_activity = Some(now);
                            } else if !is_embedded {
                                this.last_scroll_activity = Some(now);
                            }
                        }
                        if can_scroll_x {
                            this.last_scroll_x_activity = Some(now);
                        }

                        if moved_y || moved_x || !is_embedded {
                            this.target_scroll_y = next_target_y;
                            this.target_scroll_x = next_target_x;

                            if is_pixel_delta {
                                this.current_scroll_y = next_target_y;
                                this.current_scroll_x = next_target_x;
                            }

                            cx.notify();
                        }
                        cx.stop_propagation();
                    });
                }
            }
        });
    }

    pub(super) fn register_scrollbar_handlers(
        &self,
        bounds: Bounds<Pixels>,
        max_scroll: f64,
        viewport_h: f64,
        total_content_h: f64,
        window: &mut Window,
    ) {
        if !(total_content_h.is_finite() && viewport_h > 0.0 && total_content_h > viewport_h) {
            return;
        }

        let min_thumb_h = f64::from(MIN_THUMB_HEIGHT).min(viewport_h);
        let thumb_h = clamp_finite_f64(
            (viewport_h / total_content_h) * viewport_h,
            min_thumb_h,
            viewport_h,
        );
        let track_travel = (viewport_h - thumb_h).max(1.0);
        let max_scroll_f = max_scroll.max(1.0);

        let track_x =
            bounds.origin.x + bounds.size.width - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);
        let track_bounds = Bounds::new(
            point(track_x, bounds.origin.y),
            size(px(SCROLLBAR_WIDTH), bounds.size.height),
        );

        let view_down = self.view.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble
                && event.button == MouseButton::Left
                && track_bounds.contains(&event.position)
            {
                let ev_y = f64::from(f32::from(event.position.y));
                view_down.update(cx, |this, cx| {
                    this.last_scroll_activity = Some(Instant::now());
                    let progress = clamp_finite_f64(this.current_scroll_y / max_scroll_f, 0.0, 1.0);
                    let thumb_top = f64::from(f32::from(bounds.origin.y)) + progress * track_travel;
                    let thumb_bounds = Bounds::new(
                        point(track_x, px(thumb_top as f32)),
                        size(px(SCROLLBAR_WIDTH), px(thumb_h as f32)),
                    );

                    if thumb_bounds.contains(&event.position) {
                        this.is_dragging_scrollbar = true;
                        this.scrollbar_drag_offset_y = ev_y - thumb_top;
                    } else {
                        let click_y = ev_y - f64::from(f32::from(bounds.origin.y)) - thumb_h / 2.0;
                        let ratio = clamp_finite_f64(click_y / track_travel, 0.0, 1.0);
                        let next_pos = ratio * max_scroll_f;
                        this.target_scroll_y = next_pos;
                        this.current_scroll_y = next_pos;
                        this.is_dragging_scrollbar = true;
                        this.scrollbar_drag_offset_y = thumb_h / 2.0;
                        this.last_frame_time = None;
                    }
                    cx.notify();
                    cx.stop_propagation();
                });
            }
        });

        let view_move = self.view.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble {
                let is_over = track_bounds.contains(&event.position);
                view_move.update(cx, |this, cx| {
                    if this.is_hovering_scrollbar != is_over {
                        this.is_hovering_scrollbar = is_over;
                        if is_over {
                            this.last_scroll_activity = Some(Instant::now());
                        }
                        cx.notify();
                    }

                    if this.is_dragging_scrollbar {
                        if !event.dragging() {
                            this.is_dragging_scrollbar = false;
                            this.last_scroll_activity = Some(Instant::now());
                            cx.notify();
                            return;
                        }
                        this.last_scroll_activity = Some(Instant::now());
                        let ev_y = f64::from(f32::from(event.position.y));
                        let desired_thumb_top = ev_y
                            - f64::from(f32::from(bounds.origin.y))
                            - this.scrollbar_drag_offset_y;
                        let ratio = clamp_finite_f64(desired_thumb_top / track_travel, 0.0, 1.0);
                        let next_pos = ratio * max_scroll_f;
                        this.target_scroll_y = next_pos;
                        this.current_scroll_y = next_pos;
                        this.last_frame_time = None;
                        cx.notify();
                        cx.stop_propagation();
                    }
                });
            }
        });

        let view_up = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                view_up.update(cx, |this, cx| {
                    if this.is_dragging_scrollbar {
                        this.is_dragging_scrollbar = false;
                        this.last_scroll_activity = Some(Instant::now());
                        cx.notify();
                        cx.stop_propagation();
                    }
                });
            }
        });
    }

    pub(super) fn advance_scroll_animation(&self, cx: &mut App) -> (f64, f64, bool, f32, f32) {
        self.view.update(cx, |this, _cx| {
            let now = Instant::now();
            let dt = clamp_finite_f64(
                this.last_frame_time
                    .map_or(1.0 / 120.0, |t| now.duration_since(t).as_secs_f64()),
                0.001,
                0.050,
            );
            this.last_frame_time = Some(now);

            let time_since_event = this
                .last_event_time
                .map_or(Duration::from_secs(10), |t| now.duration_since(t));

            let is_gesture_active = time_since_event < GESTURE_ACTIVE_TIMEOUT;
            let diff_y = this.target_scroll_y - this.current_scroll_y;
            let diff_x = this.target_scroll_x - this.current_scroll_x;
            let alpha = 1.0 - (-f64::from(DECAY_RATE) * dt).exp();

            if diff_y.abs() > 0.05 {
                this.current_scroll_y += diff_y * alpha;
            } else if !is_gesture_active {
                this.current_scroll_y = this.target_scroll_y;
            }

            if diff_x.abs() > 0.05 {
                this.current_scroll_x += diff_x * alpha;
            } else if !is_gesture_active {
                this.current_scroll_x = this.target_scroll_x;
            }

            let remaining = (this.target_scroll_y - this.current_scroll_y)
                .abs()
                .max((this.target_scroll_x - this.current_scroll_x).abs());
            let calc_opacity = |last_activity: Option<Instant>, active: bool| -> f32 {
                let elapsed =
                    last_activity.map_or(Duration::from_secs(10), |t| now.duration_since(t));
                if active || elapsed < SCROLLBAR_IDLE_TIMEOUT {
                    1.0_f32
                } else {
                    let fade_elapsed = elapsed.saturating_sub(SCROLLBAR_IDLE_TIMEOUT).as_secs_f32();
                    clamp_finite_f32(1.0 - fade_elapsed / SCROLLBAR_FADE_DURATION, 0.0, 1.0)
                }
            };
            let opacity = calc_opacity(
                this.last_scroll_activity,
                this.is_dragging_scrollbar || this.is_hovering_scrollbar,
            );
            let opacity_x = calc_opacity(this.last_scroll_x_activity, false);

            let is_fading =
                (opacity > 0.0 && opacity < 1.0) || (opacity_x > 0.0 && opacity_x < 1.0);
            let keep_animating = is_gesture_active || remaining > 0.05 || is_fading;
            (
                this.current_scroll_y,
                this.current_scroll_x,
                keep_animating,
                opacity,
                opacity_x,
            )
        })
    }
}
