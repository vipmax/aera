use crate::display::{DisplayMap, ResolvedDisplayLine};
use crate::multibuffer::{DiffLineKind, FileDiffStatus};
use crate::syntax::{SyntaxHighlighter, TokenType};
use crate::theme::MultiBufferTheme;
use crate::view::{
    DisplayPoint, MultiBufferView, Selection, SelectionMode, clamp_char_boundary, word_range_at,
};
use gpui::{
    App, Bounds, DispatchPhase, Element, Entity, GlobalElementId, Hitbox, HitboxBehavior,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PathBuilder, Pixels, Point, ScrollDelta, ScrollEvent, ShapedLine, SharedString, TextAlign,
    TextRun, TouchPhase, Window, fill, font, point, px, size,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[cfg(target_os = "macos")]
const CODE_FONT: &str = "Menlo";

#[cfg(target_os = "windows")]
const CODE_FONT: &str = "Cascadia Code";

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
const CODE_FONT: &str = "DejaVu Sans Mono";

pub const LINE_HEIGHT: f32 = 22.0;
pub const HEADER_HEIGHT: f32 = 28.0;
pub const GUTTER_WIDTH: f32 = 54.0;

const DECAY_RATE: f32 = 32.0;
const GESTURE_ACTIVE_TIMEOUT: Duration = Duration::from_millis(150);
const SCROLLBAR_WIDTH: f32 = 6.0;
const SCROLLBAR_PADDING_RIGHT: f32 = 2.0;
const MIN_THUMB_HEIGHT: f32 = 28.0;
const SCROLLBAR_IDLE_TIMEOUT: Duration = Duration::from_millis(800);
const SCROLLBAR_FADE_DURATION: f32 = 0.35;

#[allow(clippy::large_enum_variant)]
pub enum CachedLine {
    Header {
        bg: gpui::Hsla,
        border: gpui::Hsla,
        is_collapsed: bool,
        chevron_color: gpui::Hsla,
        title: ShapedLine,
        stats: Option<ShapedLine>,
    },
    FoldGap {
        border: gpui::Hsla,
    },
    Code {
        bg: Option<gpui::Hsla>,
        indicator: Option<gpui::Hsla>,
        gutter: Option<ShapedLine>,
        text: ShapedLine,
    },
}

impl std::fmt::Debug for CachedLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Header { .. } => f.debug_struct("Header").finish_non_exhaustive(),
            Self::FoldGap { .. } => f.debug_struct("FoldGap").finish_non_exhaustive(),
            Self::Code { .. } => f.debug_struct("Code").finish_non_exhaustive(),
        }
    }
}

pub const SHAPE_CACHE_SLOTS: usize = 8192;

pub struct ShapeCache {
    entries: Vec<Option<(usize, u64, CachedLine)>>,
    sticky_cache: Option<(usize, bool, ShapedLine, Option<ShapedLine>)>,
}

impl std::fmt::Debug for ShapeCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ShapeCache")
            .field("slots", &self.entries.len())
            .finish_non_exhaustive()
    }
}

impl Default for ShapeCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ShapeCache {
    pub fn new() -> Self {
        Self {
            entries: (0..SHAPE_CACHE_SLOTS).map(|_| None).collect(),
            sticky_cache: None,
        }
    }

    #[inline]
    pub fn get(&self, line_idx: usize, version: u64) -> Option<&CachedLine> {
        let slot = line_idx % SHAPE_CACHE_SLOTS;
        if let Some((idx, v, ref cached)) = self.entries[slot]
            && idx == line_idx
            && v == version
        {
            return Some(cached);
        }
        None
    }

    #[inline]
    pub fn insert(&mut self, line_idx: usize, version: u64, cached: CachedLine) {
        let slot = line_idx % SHAPE_CACHE_SLOTS;
        self.entries[slot] = Some((line_idx, version, cached));
    }

    pub fn clear(&mut self) {
        for entry in &mut self.entries {
            *entry = None;
        }
        self.sticky_cache = None;
    }
}

pub struct MultiBufferElement {
    pub view: Entity<MultiBufferView>,
    pub display_map: Arc<DisplayMap>,
    pub theme: Arc<MultiBufferTheme>,
    pub cache: Rc<RefCell<ShapeCache>>,
}

impl std::fmt::Debug for MultiBufferElement {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiBufferElement")
            .field("total_display_lines", &self.display_map.total_display_lines())
            .finish_non_exhaustive()
    }
}

impl Element for MultiBufferElement {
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
        let style = gpui::Style {
            size: gpui::Size {
                width: gpui::relative(1.0).into(),
                height: gpui::relative(1.0).into(),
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
        let total_lines = self.display_map.total_display_lines();
        let total_content_h = (total_lines as f64 * f64::from(LINE_HEIGHT)).max(1.0);
        let viewport_h = f64::from(f32::from(bounds.size.height));
        let max_scroll = (total_content_h - viewport_h).max(0.0);

        // Clamp scroll if content shrank (e.g. after collapsing a file)
        self.view.update(cx, |this, _| {
            this.last_viewport_height = viewport_h;
            if this.target_scroll_y > max_scroll {
                this.target_scroll_y = max_scroll;
            }
            if this.current_scroll_y > max_scroll {
                this.current_scroll_y = max_scroll;
            }
        });

        // 0. Header click -> toggle collapse (normal headers & sticky header),
        //    and code click -> place cursor / start selection
        let view_click = self.view.clone();
        let click_dm = self.display_map.clone();
        let click_theme = self.theme.clone();
        let click_cache = self.cache.clone();
        let click_hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !click_hitbox.is_hovered(window)
            {
                return;
            }

            let scrollbar_x = bounds.origin.x + bounds.size.width
                - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);
            if total_content_h > viewport_h && event.position.x >= scrollbar_x {
                return;
            }

            let current_scroll = view_click.read(cx).current_scroll_y;
            let line_h_f64 = f64::from(LINE_HEIGHT);
            let first_visible = (current_scroll / line_h_f64).floor().max(0.0) as usize;
            let subpixel_y = (current_scroll - (first_visible as f64 * line_h_f64)) as f32;
            let rel_y = f32::from(event.position.y - bounds.origin.y);

            // Check sticky header first (it overlays the top of the viewport)
            if let Some(first_loc_idx) = click_dm.excerpt_index_for_display_line(first_visible)
                && let Some(loc) = click_dm.excerpt_locations.get(first_loc_idx)
                && (first_visible > loc.display_range.start || subpixel_y > 0.001)
            {
                let mut sticky_offset_y: f32 = 0.0;
                for next_loc in &click_dm.excerpt_locations[(first_loc_idx + 1)..] {
                    if next_loc.has_header {
                        let rel_ix =
                            next_loc.display_range.start as isize - first_visible as isize;
                        let next_header_top = rel_ix as f32 * LINE_HEIGHT - subpixel_y;
                        if next_header_top < HEADER_HEIGHT {
                            sticky_offset_y = next_header_top - HEADER_HEIGHT;
                        }
                        break;
                    }
                }
                if rel_y >= sticky_offset_y && rel_y < sticky_offset_y + LINE_HEIGHT {
                    let target_excerpt = loc.excerpt_index;
                    view_click.update(cx, |this, cx| {
                        this.toggle_collapse(target_excerpt, cx);
                    });
                    cx.stop_propagation();
                    return;
                }
            }

            // Otherwise check regular visible line under cursor
            let clicked_line = ((current_scroll + f64::from(rel_y)) / line_h_f64).floor();
            if clicked_line >= 0.0 {
                let line_idx = clicked_line as usize;
                if let Some(loc_idx) = click_dm.excerpt_index_for_display_line(line_idx)
                    && let Some(loc) = click_dm.excerpt_locations.get(loc_idx)
                    && loc.has_header
                    && line_idx == loc.display_range.start
                {
                    let target_excerpt = loc.excerpt_index;
                    view_click.update(cx, |this, cx| {
                        this.toggle_collapse(target_excerpt, cx);
                    });
                    cx.stop_propagation();
                    return;
                }
            }

            // Not a header: focus and place cursor / start selection on nearest code line
            let pt = {
                let mut cache_ref = click_cache.borrow_mut();
                hit_test_code_position(
                    event.position,
                    bounds,
                    current_scroll,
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

        // 0b. Selection drag (MouseMove) & release (MouseUp)
        let view_sel_move = self.view.clone();
        let move_dm = self.display_map.clone();
        let move_theme = self.theme.clone();
        let move_cache = self.cache.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let (is_selecting, current_scroll, anchor_row, mode) = {
                let v = view_sel_move.read(cx);
                (
                    v.is_selecting,
                    v.current_scroll_y,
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
            let raw_line = ((current_scroll + f64::from(rel_y)) / f64::from(LINE_HEIGHT))
                .floor()
                .max(0.0) as usize;
            let prefer_down = raw_line >= anchor_row;

            let pt = {
                let mut cache_ref = move_cache.borrow_mut();
                hit_test_code_position(
                    event.position,
                    bounds,
                    current_scroll,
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

        // 1. Scroll event listener
        let view_handle = self.view.clone();
        let event_hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && event_hitbox.should_handle_scroll(window) {
                let is_pixel_delta = matches!(event.delta, ScrollDelta::Pixels(_));
                let delta_y = match event.delta {
                    ScrollDelta::Pixels(pt) => f64::from(f32::from(pt.y)),
                    ScrollDelta::Lines(pt) => f64::from(pt.y * LINE_HEIGHT * 3.0),
                };

                let is_ended = matches!(event.touch_phase, TouchPhase::Ended);

                if delta_y != 0.0 || is_ended {
                    view_handle.update(cx, |this, cx| {
                        let now = Instant::now();
                        this.last_event_time = Some(now);
                        this.last_scroll_activity = Some(now);

                        let next_target = (this.target_scroll_y - delta_y).clamp(0.0, max_scroll);
                        this.target_scroll_y = next_target;

                        if is_pixel_delta {
                            this.current_scroll_y = next_target;
                        }

                        cx.notify();
                        cx.stop_propagation();
                    });
                }
            }
        });

        // 2. Scrollbar dragging & click jump
        if total_content_h > viewport_h {
            let thumb_h = ((viewport_h / total_content_h) * viewport_h)
                .clamp(f64::from(MIN_THUMB_HEIGHT), viewport_h);
            let track_travel = (viewport_h - thumb_h).max(1.0);
            let max_scroll_f = max_scroll.max(1.0);

            let track_x = bounds.origin.x + bounds.size.width
                - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);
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
                        let progress = (this.current_scroll_y / max_scroll_f).clamp(0.0, 1.0);
                        let thumb_top =
                            f64::from(f32::from(bounds.origin.y)) + progress * track_travel;
                        let thumb_bounds = Bounds::new(
                            point(track_x, px(thumb_top as f32)),
                            size(px(SCROLLBAR_WIDTH), px(thumb_h as f32)),
                        );

                        if thumb_bounds.contains(&event.position) {
                            this.is_dragging_scrollbar = true;
                            this.scrollbar_drag_offset_y = ev_y - thumb_top;
                        } else {
                            let click_y =
                                ev_y - f64::from(f32::from(bounds.origin.y)) - thumb_h / 2.0;
                            let ratio = (click_y / track_travel).clamp(0.0, 1.0);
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
                            let ratio = (desired_thumb_top / track_travel).clamp(0.0, 1.0);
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

        // 3. Smooth animation calculations
        let (current_scroll, is_animating, scrollbar_opacity) = self.view.update(cx, |this, _cx| {
            let now = Instant::now();
            let dt = this
                .last_frame_time
                .map_or(1.0 / 120.0, |t| now.duration_since(t).as_secs_f64())
                .clamp(0.001, 0.050);
            this.last_frame_time = Some(now);

            let time_since_event = this
                .last_event_time
                .map_or(Duration::from_secs(10), |t| now.duration_since(t));

            let is_gesture_active = time_since_event < GESTURE_ACTIVE_TIMEOUT;
            let diff = this.target_scroll_y - this.current_scroll_y;

            if diff.abs() > 0.05 {
                let alpha = 1.0 - (-f64::from(DECAY_RATE) * dt).exp();
                this.current_scroll_y += diff * alpha;
            } else if !is_gesture_active {
                this.current_scroll_y = this.target_scroll_y;
            }

            let remaining = (this.target_scroll_y - this.current_scroll_y).abs();
            let time_since_activity = this
                .last_scroll_activity
                .map_or(Duration::from_secs(10), |t| now.duration_since(t));

            let opacity = if this.is_dragging_scrollbar
                || this.is_hovering_scrollbar
                || time_since_activity < SCROLLBAR_IDLE_TIMEOUT
            {
                1.0_f32
            } else {
                let fade_elapsed = (time_since_activity - SCROLLBAR_IDLE_TIMEOUT).as_secs_f32();
                (1.0 - fade_elapsed / SCROLLBAR_FADE_DURATION).clamp(0.0, 1.0)
            };

            let is_fading = opacity > 0.0 && opacity < 1.0;
            let keep_animating = is_gesture_active || remaining > 0.05 || is_fading;
            (this.current_scroll_y, keep_animating, opacity)
        });

        if is_animating {
            window.request_animation_frame();
        }

        let theme = &self.theme;
        if total_lines == 0 {
            window.paint_quad(fill(bounds, theme.bg_editor));
            return;
        }

        let line_h = px(LINE_HEIGHT);
        let line_h_f64 = f64::from(LINE_HEIGHT);
        let first_visible = (current_scroll / line_h_f64).floor().max(0.0) as usize;
        let subpixel_y = (current_scroll - (first_visible as f64 * line_h_f64)) as f32;

        let visible_count = (f32::from(bounds.size.height) / LINE_HEIGHT).ceil() as usize + 2;
        let last_visible = (first_visible + visible_count).min(total_lines);

        // 4. Fill editor canvas background
        window.paint_quad(fill(bounds, theme.bg_editor));

        let code_font = font(CODE_FONT);
        let version = self.display_map.multi_buffer.version;
        let (selection, is_focused) = {
            let v = self.view.read(cx);
            (v.selection, v.focus_handle.is_focused(window))
        };
        let mut cache_ref = self.cache.borrow_mut();

        // 5. Render visible lines with cache lookup
        for line_idx in first_visible..last_visible {
            let rel_ix = line_idx - first_visible;
            let exact_top = bounds.origin.y + px(rel_ix as f32 * LINE_HEIGHT - subpixel_y);
            let row_bounds = Bounds::new(
                point(bounds.origin.x, exact_top),
                size(bounds.size.width, line_h),
            );

            if cache_ref.get(line_idx, version).is_none()
                && let Some(resolved) = self.display_map.resolve_display_line(line_idx)
            {
                let cached = match resolved {
                    ResolvedDisplayLine::Header {
                        file_path,
                        file_status,
                        additions,
                        deletions,
                        is_collapsed,
                    } => {
                        let (title, stats) = shape_header_lines(
                            file_path,
                            file_status,
                            additions,
                            deletions,
                            &code_font,
                            theme,
                            window,
                        );

                        CachedLine::Header {
                            bg: theme.bg_file_header.into(),
                            border: theme.border.into(),
                            is_collapsed,
                            chevron_color: theme.fg_secondary.into(),
                            title,
                            stats,
                        }
                    }

                    ResolvedDisplayLine::FoldGap { .. } => CachedLine::FoldGap {
                        border: theme.border.into(),
                    },

                    ResolvedDisplayLine::Code {
                        diff_kind,
                        text,
                        old_lineno,
                        new_lineno,
                        language,
                    } => {
                        let bg = match diff_kind {
                            DiffLineKind::Added => Some(theme.bg_line_added.into()),
                            DiffLineKind::Deleted => Some(theme.bg_line_deleted.into()),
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
                            px(12.0),
                            &[gutter_run],
                            None,
                        );

                        let text_shaped =
                            shape_code_text(text, language, &code_font, theme, window);

                        CachedLine::Code {
                            bg,
                            indicator,
                            gutter: Some(gutter_shaped),
                            text: text_shaped,
                        }
                    }
                };

                cache_ref.insert(line_idx, version, cached);
            }

            if let Some(cached) = cache_ref.get(line_idx, version) {
                match cached {
                    CachedLine::Header {
                        bg,
                        border,
                        is_collapsed,
                        chevron_color,
                        title,
                        stats,
                    } => {
                        window.paint_quad(fill(row_bounds, *bg));
                        let border_bounds = Bounds::new(
                            point(bounds.origin.x, exact_top + line_h - px(1.0)),
                            size(bounds.size.width, px(1.0)),
                        );
                        window.paint_quad(fill(border_bounds, *border));
                        paint_chevron(
                            point(bounds.origin.x + px(17.0), exact_top + line_h * 0.5),
                            *is_collapsed,
                            *chevron_color,
                            window,
                        );
                        let _ = title.paint(
                            point(bounds.origin.x + px(34.0), exact_top),
                            line_h,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        if let Some(stats_shaped) = stats {
                            let right_x = bounds.origin.x + bounds.size.width
                                - px(14.0)
                                - stats_shaped.width;
                            let _ = stats_shaped.paint(
                                point(right_x, exact_top),
                                line_h,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    }

                    CachedLine::FoldGap { border } => {
                        let sep_y = row_bounds.origin.y + (line_h * 0.5).floor();
                        let sep_bounds = Bounds::new(
                            point(row_bounds.origin.x, sep_y),
                            size(row_bounds.size.width, px(1.0)),
                        );
                        window.paint_quad(fill(sep_bounds, *border));
                    }

                    CachedLine::Code {
                        bg,
                        indicator,
                        gutter,
                        text,
                    } => {
                        if let Some(bg_color) = bg {
                            window.paint_quad(fill(row_bounds, *bg_color));
                        }
                        if let Some(ind_color) = indicator {
                            let ind_bounds = Bounds::new(
                                point(row_bounds.origin.x, exact_top),
                                size(px(3.0), line_h),
                            );
                            window.paint_quad(fill(ind_bounds, *ind_color));
                        }
                        let text_origin_x = row_bounds.origin.x + px(GUTTER_WIDTH + 6.0);
                        if let Some(sel) = selection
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
                                let clamped_start = x_start.min(max_x);
                                let clamped_end = x_end.min(max_x);
                                if clamped_end > clamped_start {
                                    let sel_bounds = Bounds::new(
                                        point(clamped_start, exact_top),
                                        size(clamped_end - clamped_start, line_h),
                                    );
                                    window.paint_quad(fill(sel_bounds, theme.selection_bg));
                                }
                            }
                        }
                        if let Some(gutter_shaped) = gutter {
                            let _ = gutter_shaped.paint(
                                point(row_bounds.origin.x + px(6.0), exact_top),
                                line_h,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                        let _ = text.paint(
                            point(text_origin_x, exact_top),
                            line_h,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                        if is_focused
                            && let Some(sel) = selection
                            && sel.head.row == line_idx
                        {
                            let cursor_x = text_origin_x + text.x_for_index(sel.head.col);
                            let cursor_bounds = Bounds::new(
                                point(cursor_x, exact_top + px(2.0)),
                                size(px(2.0), line_h - px(4.0)),
                            );
                            window.paint_quad(fill(cursor_bounds, theme.cursor));
                        }
                    }
                }
            }
        }

        // 6. Sticky File Header
        if let Some(first_loc_idx) = self.display_map.excerpt_index_for_display_line(first_visible)
            && let Some(loc) = self.display_map.excerpt_locations.get(first_loc_idx)
        {
            let excerpt = &self.display_map.multi_buffer.excerpts[loc.excerpt_index];
            let is_scrolled_past_header =
                first_visible > loc.display_range.start || subpixel_y > 0.001;

            if is_scrolled_past_header {
                let mut sticky_offset_y: f32 = 0.0;
                for next_loc in &self.display_map.excerpt_locations[(first_loc_idx + 1)..] {
                    if next_loc.has_header {
                        let rel_ix =
                            next_loc.display_range.start as isize - first_visible as isize;
                        let next_header_top = rel_ix as f32 * LINE_HEIGHT - subpixel_y;
                        if next_header_top < HEADER_HEIGHT {
                            sticky_offset_y = next_header_top - HEADER_HEIGHT;
                        }
                        break;
                    }
                }

                let header_origin_y = bounds.origin.y + px(sticky_offset_y);
                let header_bounds = Bounds::new(
                    point(bounds.origin.x, header_origin_y),
                    size(bounds.size.width, line_h),
                );

                window.paint_quad(fill(header_bounds, theme.bg_file_header));

                let border_bounds = Bounds::new(
                    point(bounds.origin.x, header_origin_y + line_h - px(1.0)),
                    size(bounds.size.width, px(1.0)),
                );
                window.paint_quad(fill(border_bounds, theme.border));

                let file_idx = loc.excerpt_index;
                let need_reshape = match &cache_ref.sticky_cache {
                    Some((cached_idx, cached_collapsed, _, _)) => {
                        *cached_idx != file_idx || *cached_collapsed != excerpt.is_collapsed
                    }
                    None => true,
                };

                if need_reshape {
                    let buf = self.display_map.multi_buffer.buffer(excerpt.buffer_id);
                    let adds = buf.map_or(0, |b| b.total_additions);
                    let dels = buf.map_or(0, |b| b.total_deletions);
                    let (title, stats) = shape_header_lines(
                        &excerpt.file_path,
                        excerpt.file_status,
                        adds,
                        dels,
                        &code_font,
                        theme,
                        window,
                    );
                    cache_ref.sticky_cache = Some((file_idx, excerpt.is_collapsed, title, stats));
                }

                if let Some((_, is_collapsed, ref title, ref stats)) = cache_ref.sticky_cache {
                    paint_chevron(
                        point(bounds.origin.x + px(17.0), header_origin_y + line_h * 0.5),
                        is_collapsed,
                        theme.fg_secondary.into(),
                        window,
                    );
                    let _ = title.paint(
                        point(bounds.origin.x + px(34.0), header_origin_y),
                        line_h,
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                    if let Some(stats_shaped) = stats {
                        let right_x = bounds.origin.x + bounds.size.width
                            - px(14.0)
                            - stats_shaped.width;
                        let _ = stats_shaped.paint(
                            point(right_x, header_origin_y),
                            line_h,
                            TextAlign::Left,
                            None,
                            window,
                            cx,
                        );
                    }
                }
            }
        }

        // 7. Custom Overlay Scrollbar
        if total_lines > 0 && scrollbar_opacity > 0.001 {
            let total_content_h = total_lines as f64 * f64::from(LINE_HEIGHT);
            let viewport_h = f64::from(f32::from(bounds.size.height));

            if total_content_h > viewport_h {
                let thumb_h = ((viewport_h / total_content_h) * viewport_h)
                    .clamp(f64::from(MIN_THUMB_HEIGHT), viewport_h);
                let track_travel = (viewport_h - thumb_h).max(1.0);
                let max_scroll_f = (total_content_h - viewport_h).max(1.0);
                let progress = (current_scroll / max_scroll_f).clamp(0.0, 1.0);
                let thumb_top = f64::from(f32::from(bounds.origin.y)) + progress * track_travel;

                let track_x = bounds.origin.x + bounds.size.width
                    - px(SCROLLBAR_WIDTH + SCROLLBAR_PADDING_RIGHT);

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
        }
    }
}

fn shape_header_lines(
    file_path: &str,
    file_status: FileDiffStatus,
    additions: usize,
    deletions: usize,
    code_font: &gpui::Font,
    theme: &MultiBufferTheme,
    window: &mut Window,
) -> (ShapedLine, Option<ShapedLine>) {
    let title_color = match file_status {
        FileDiffStatus::Added => theme.fg_added,
        FileDiffStatus::Deleted => theme.fg_deleted,
        _ => theme.fg_primary,
    };

    let (title_text, title_runs) = match file_path.rsplit_once('/') {
        Some((dir, name)) if !dir.is_empty() => {
            let full = format!("{name}  {dir}");
            let name_len = name.len();
            let rest_len = full.len() - name_len;
            let runs = vec![
                TextRun {
                    len: name_len,
                    font: code_font.clone().bold(),
                    color: title_color.into(),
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
            (full, runs)
        }
        _ => {
            let full = file_path.to_string();
            let runs = vec![TextRun {
                len: full.len(),
                font: code_font.clone().bold(),
                color: title_color.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            (full, runs)
        }
    };

    let title_shaped = window.text_system().shape_line(
        SharedString::from(title_text),
        px(12.5),
        &title_runs,
        None,
    );

    let stats_shaped = if additions > 0 || deletions > 0 {
        let mut stats_text = String::new();
        let mut stats_runs = Vec::new();
        if additions > 0 {
            let s = format!("+{additions}");
            stats_runs.push(TextRun {
                len: s.len(),
                font: code_font.clone().bold(),
                color: theme.fg_added.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            stats_text.push_str(&s);
        }
        if deletions > 0 {
            let prefix = if additions > 0 { "  " } else { "" };
            let s = format!("{prefix}-{deletions}");
            stats_runs.push(TextRun {
                len: s.len(),
                font: code_font.clone().bold(),
                color: theme.fg_deleted.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            stats_text.push_str(&s);
        }
        Some(window.text_system().shape_line(
            SharedString::from(stats_text),
            px(12.0),
            &stats_runs,
            None,
        ))
    } else {
        None
    };

    (title_shaped, stats_shaped)
}

fn paint_chevron(center: Point<Pixels>, is_collapsed: bool, color: gpui::Hsla, window: &mut Window) {
    let mut builder = PathBuilder::stroke(px(1.4));
    if is_collapsed {
        builder.move_to(point(center.x - px(1.5), center.y - px(3.5)));
        builder.line_to(point(center.x + px(2.0), center.y));
        builder.line_to(point(center.x - px(1.5), center.y + px(3.5)));
    } else {
        builder.move_to(point(center.x - px(3.5), center.y - px(1.5)));
        builder.line_to(point(center.x, center.y + px(2.0)));
        builder.line_to(point(center.x + px(3.5), center.y - px(1.5)));
    }
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

#[allow(clippy::too_many_arguments)]
fn hit_test_code_position(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    current_scroll: f64,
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

    let rel_y = f32::from(pos.y - bounds.origin.y);
    let raw_line = ((current_scroll + f64::from(rel_y)) / f64::from(LINE_HEIGHT))
        .floor()
        .max(0.0) as usize;
    let clamped = raw_line.min(total_lines - 1);

    let code_row = find_nearest_code_line(display_map, clamped, prefer_down)?;
    let ResolvedDisplayLine::Code { text, language, .. } =
        display_map.resolve_display_line(code_row)?
    else {
        return None;
    };

    let rel_x = (pos.x - (bounds.origin.x + px(GUTTER_WIDTH + 6.0))).max(px(0.0));
    let version = display_map.multi_buffer.version;

    let col = if let Some(CachedLine::Code { text: shaped, .. }) = cache.get(code_row, version) {
        shaped.closest_index_for_x(rel_x)
    } else {
        let code_font = font(CODE_FONT);
        let shaped = shape_code_text(text, language, &code_font, theme, window);
        shaped.closest_index_for_x(rel_x)
    };

    Some(DisplayPoint::new(
        code_row,
        clamp_char_boundary(text, col),
    ))
}

fn find_nearest_code_line(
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

fn shape_code_text(
    text: &str,
    language: &'static str,
    code_font: &gpui::Font,
    theme: &MultiBufferTheme,
    window: &mut Window,
) -> ShapedLine {
    let mut runs = Vec::new();
    if text.is_empty() {
        runs.push(TextRun {
            len: 0,
            font: code_font.clone(),
            color: theme.fg_primary.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    } else {
        let spans = SyntaxHighlighter::tokenize(text, language);
        for span in spans {
            if span.range.is_empty() {
                continue;
            }
            let token_color = match span.token_type {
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
                len: span.range.len(),
                font: match span.token_type {
                    TokenType::Keyword => code_font.clone().bold(),
                    _ => code_font.clone(),
                },
                color: token_color.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
    }
    window.text_system().shape_line(
        SharedString::from(text.to_string()),
        px(13.0),
        &runs,
        None,
    )
}
