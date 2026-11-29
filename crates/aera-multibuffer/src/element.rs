use crate::display::{DisplayMap, ExpandDirection, ExpandInfo, ResolvedDisplayLine};
use crate::multibuffer::{DiffLineKind, FileDiffStatus};
use crate::syntax::{SyntaxHighlighter, TokenType};
use crate::theme::MultiBufferTheme;
use crate::view::{
    DisplayPoint, MultiBufferView, PaintFileIconFn, QuoteHighlightRange, ScrollAxis, Selection,
    SelectionMode, clamp_char_boundary, is_markdown_file, prev_char_boundary, word_range_at,
};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, DispatchPhase, Element, Entity,
    GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, Pixels, Point, ScrollDelta,
    ScrollEvent, ShapedLine, SharedString, TextAlign, TextRun, TouchPhase, Window, fill, font,
    point, px, size,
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
pub const HEADER_HEIGHT: f32 = 34.0;
pub const GUTTER_WIDTH: f32 = 58.0;
pub const CODE_LEFT_PADDING: f32 = 12.0;
const CLOSE_BTN_CENTER_RIGHT: f32 = 18.0;
const CLOSE_BTN_HIT_LEFT: f32 = 30.0;
const CLOSE_BTN_HIT_RIGHT: f32 = 8.0;
const PREVIEW_BTN_CENTER_RIGHT_WITH_CLOSE: f32 = 44.0;
const PREVIEW_BTN_HIT_LEFT_WITH_CLOSE: f32 = 55.0;
const PREVIEW_BTN_HIT_RIGHT_WITH_CLOSE: f32 = 33.0;

const DECAY_RATE: f32 = 32.0;
const GESTURE_ACTIVE_TIMEOUT: Duration = Duration::from_millis(150);
const SCROLLBAR_WIDTH: f32 = 6.0;
const SCROLLBAR_PADDING_RIGHT: f32 = 2.0;
const MIN_THUMB_HEIGHT: f32 = 28.0;
const SCROLLBAR_IDLE_TIMEOUT: Duration = Duration::from_millis(800);
const SCROLLBAR_FADE_DURATION: f32 = 0.35;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HeaderAction {
    Close,
    Preview,
}

fn can_preview_excerpt(file_path: &str, file_status: FileDiffStatus) -> bool {
    is_markdown_file(file_path) && file_status != FileDiffStatus::Deleted
}

fn header_button_reserved(can_close: bool, can_preview: bool) -> f32 {
    match (can_close, can_preview) {
        (false, false) => 0.0,
        (true, false) | (false, true) => CLOSE_BTN_HIT_LEFT,
        (true, true) => PREVIEW_BTN_HIT_LEFT_WITH_CLOSE + 1.0,
    }
}

fn hit_test_header_action_x(
    rel_right: f32,
    can_close: bool,
    can_preview: bool,
) -> Option<HeaderAction> {
    if can_close && (CLOSE_BTN_HIT_RIGHT..=CLOSE_BTN_HIT_LEFT).contains(&rel_right) {
        return Some(HeaderAction::Close);
    }
    if can_preview {
        let (right, left) = if can_close {
            (
                PREVIEW_BTN_HIT_RIGHT_WITH_CLOSE,
                PREVIEW_BTN_HIT_LEFT_WITH_CLOSE,
            )
        } else {
            (CLOSE_BTN_HIT_RIGHT, CLOSE_BTN_HIT_LEFT)
        };
        if (right..=left).contains(&rel_right) {
            return Some(HeaderAction::Preview);
        }
    }
    None
}

pub struct HeaderTitle {
    pub shaped: ShapedLine,
    pub text: String,
    pub name_len: usize,
    pub color: gpui::Hsla,
}

impl std::fmt::Debug for HeaderTitle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeaderTitle")
            .field("text", &self.text)
            .finish_non_exhaustive()
    }
}

pub struct HeaderStats {
    pub shaped: ShapedLine,
    pub additions: usize,
    pub deletions: usize,
}

impl std::fmt::Debug for HeaderStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HeaderStats")
            .field("additions", &self.additions)
            .field("deletions", &self.deletions)
            .finish_non_exhaustive()
    }
}

#[allow(clippy::large_enum_variant)]
pub enum CachedLine {
    Header {
        file_path: String,
        bg: gpui::Hsla,
        border: gpui::Hsla,
        is_collapsed: bool,
        is_dirty: bool,
        can_close: bool,
        can_preview: bool,
        chevron_color: gpui::Hsla,
        title: HeaderTitle,
        stats: Option<HeaderStats>,
    },
    FoldGap {
        border: gpui::Hsla,
    },
    InlineQuote {
        gutter_icon: Option<(ShapedLine, Pixels)>,
    },
    Code {
        bg: Option<gpui::Hsla>,
        word_diff_bg: Option<gpui::Hsla>,
        word_diff_rects: Option<Box<[(Pixels, Pixels)]>>,
        indicator: Option<gpui::Hsla>,
        gutter: Option<ShapedLine>,
        text: ShapedLine,
        expand_info: Option<ExpandInfo>,
    },
}

impl std::fmt::Debug for CachedLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Header { .. } => f.debug_struct("Header").finish_non_exhaustive(),
            Self::FoldGap { .. } => f.debug_struct("FoldGap").finish_non_exhaustive(),
            Self::InlineQuote { .. } => f.debug_struct("InlineQuote").finish_non_exhaustive(),
            Self::Code { .. } => f.debug_struct("Code").finish_non_exhaustive(),
        }
    }
}

pub const SHAPE_CACHE_SLOTS: usize = 8192;

struct StickyHeaderCache {
    version: u64,
    excerpt_idx: usize,
    file_path: std::sync::Arc<str>,
    is_collapsed: bool,
    is_dirty: bool,
    can_close: bool,
    can_preview: bool,
    title: HeaderTitle,
    stats: Option<HeaderStats>,
}

impl std::fmt::Debug for StickyHeaderCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StickyHeaderCache")
            .field("excerpt_idx", &self.excerpt_idx)
            .field("file_path", &self.file_path)
            .field("is_collapsed", &self.is_collapsed)
            .field("can_close", &self.can_close)
            .field("can_preview", &self.can_preview)
            .finish_non_exhaustive()
    }
}

pub struct ShapeCache {
    entries: Vec<Option<(usize, u64, CachedLine)>>,
    sticky_cache: Option<StickyHeaderCache>,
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
            .field(
                "total_display_lines",
                &self.display_map.total_display_lines(),
            )
            .finish_non_exhaustive()
    }
}

pub struct PreparedInlineSlot {
    pub bounds: Bounds<Pixels>,
    pub element: AnyElement,
}

impl std::fmt::Debug for PreparedInlineSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreparedInlineSlot")
            .field("bounds", &self.bounds)
            .finish_non_exhaustive()
    }
}

pub struct MultiBufferPrepaintState {
    pub hitbox: Hitbox,
    pub slots: Vec<PreparedInlineSlot>,
}

impl std::fmt::Debug for MultiBufferPrepaintState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MultiBufferPrepaintState")
            .field("slots", &self.slots.len())
            .finish_non_exhaustive()
    }
}

impl Element for MultiBufferElement {
    type RequestLayoutState = ();
    type PrepaintState = MultiBufferPrepaintState;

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
        cx: &mut App,
    ) -> Self::PrepaintState {
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);

        let (current_scroll_y, slot_specs) = {
            let v = self.view.read(cx);
            let specs: Vec<_> = v
                .inline_quote_slots
                .iter()
                .map(|s| (s.block.id, s.block.height_in_lines, s.render.clone()))
                .collect();
            (v.current_scroll_y, specs)
        };

        let mut slots = Vec::new();
        if !slot_specs.is_empty() {
            let line_height = self.theme.line_height;
            let viewport_h = f64::from(f32::from(bounds.size.height));
            let slot_clip_bounds = if let Some((_, sticky_offset_y)) =
                sticky_header_state(&self.display_map, current_scroll_y, line_height)
            {
                let clip_top = (sticky_offset_y + HEADER_HEIGHT).max(0.0);
                let next_h = (f32::from(bounds.size.height) - clip_top).max(0.0);
                Bounds::new(
                    point(bounds.origin.x, bounds.origin.y + px(clip_top)),
                    size(bounds.size.width, px(next_h)),
                )
            } else {
                bounds
            };
            // 3px accent bar + 4px PromptInput left padding = 7px, so text aligns 1:1 with code at CODE_LEFT_PADDING.
            let slot_left = (GUTTER_WIDTH + CODE_LEFT_PADDING - 7.0).max(GUTTER_WIDTH + 2.0);
            let slot_x = bounds.origin.x + px(slot_left);
            let slot_width = (bounds.size.width - px(slot_left) - px(12.0)).max(px(40.0));
            let mut resized: Vec<(u64, usize)> = Vec::new();

            for (block_id, height_in_lines, render_fn) in slot_specs {
                let Some(range) = self.display_map.inline_block_display_range(block_id) else {
                    continue;
                };
                let slot_y = self
                    .display_map
                    .y_for_line(range.start, line_height, HEADER_HEIGHT)
                    - current_scroll_y;
                let slot_h_f = height_in_lines.max(1) as f32 * line_height;
                if slot_y + f64::from(slot_h_f) < 0.0 || slot_y >= viewport_h {
                    continue;
                }

                let mut el = render_fn(window, cx);
                let measured = el.layout_as_root(
                    size(
                        AvailableSpace::Definite(slot_width),
                        AvailableSpace::MinContent,
                    ),
                    window,
                    cx,
                );
                let needed_lines =
                    ((f32::from(measured.height) / line_height).ceil() as usize).max(1);
                if needed_lines != height_in_lines {
                    resized.push((block_id, needed_lines));
                }

                let alloc_h = px(height_in_lines.max(1) as f32 * line_height);
                let origin = point(slot_x, bounds.origin.y + px(slot_y as f32));
                window.with_content_mask(
                    Some(ContentMask {
                        bounds: slot_clip_bounds,
                    }),
                    |window| {
                        el.prepaint_as_root(
                            origin,
                            size(
                                AvailableSpace::Definite(slot_width),
                                AvailableSpace::Definite(alloc_h),
                            ),
                            window,
                            cx,
                        );
                    },
                );
                slots.push(PreparedInlineSlot {
                    bounds: Bounds::new(origin, size(slot_width, alloc_h))
                        .intersect(&slot_clip_bounds),
                    element: el,
                });
            }

            if !resized.is_empty() {
                let view = self.view.clone();
                cx.defer(move |cx| {
                    view.update(cx, |v, cx| {
                        for (id, h) in resized {
                            v.set_inline_quote_height(id, h, cx);
                        }
                    });
                });
            }
        }

        MultiBufferPrepaintState { hitbox, slots }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint_state: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let hitbox = &prepaint_state.hitbox;
        let line_height = self.theme.line_height;
        let total_lines = self.display_map.total_display_lines();
        let exact_content_h = self.display_map.total_height(line_height, HEADER_HEIGHT);
        let total_content_h = exact_content_h.max(1.0);
        let raw_viewport_h = f64::from(f32::from(bounds.size.height));
        let viewport_h = if raw_viewport_h.is_finite() {
            raw_viewport_h.max(0.0)
        } else {
            0.0
        };
        let max_scroll = if total_content_h.is_finite() {
            (total_content_h - viewport_h).max(0.0)
        } else {
            0.0
        };
        let raw_width = f64::from(f32::from(bounds.size.width));
        let code_viewport_w = if raw_width.is_finite() {
            (raw_width - f64::from(GUTTER_WIDTH + CODE_LEFT_PADDING) - 24.0).max(1.0)
        } else {
            1.0
        };

        // Clamp scroll if content shrank (e.g. after collapsing a file) or if values became non-finite
        let max_scroll_x = self.view.update(cx, |this, _| {
            this.last_viewport_height = viewport_h;
            this.target_scroll_y = clamp_finite_f64(this.target_scroll_y, 0.0, max_scroll);
            this.current_scroll_y = clamp_finite_f64(this.current_scroll_y, 0.0, max_scroll);
            let max_x = if this.max_code_width.is_finite() {
                (this.max_code_width - code_viewport_w).max(0.0)
            } else {
                0.0
            };
            this.target_scroll_x = clamp_finite_f64(this.target_scroll_x, 0.0, max_x);
            this.current_scroll_x = clamp_finite_f64(this.current_scroll_x, 0.0, max_x);
            max_x
        });

        // 0. Header click -> header buttons / toggle collapse (normal headers & sticky header),
        //    and code click -> place cursor / start selection
        let view_click = self.view.clone();
        let click_dm = self.display_map.clone();
        let click_theme = self.theme.clone();
        let click_cache = self.cache.clone();
        let click_hitbox = hitbox.clone();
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
                sticky_header_state(&click_dm, current_scroll, line_height)
                && rel_y >= sticky_offset_y
                && rel_y < sticky_offset_y + HEADER_HEIGHT
            {
                let excerpt = &click_dm.multi_buffer.excerpts[target_excerpt];
                let can_close = excerpt.file_status == FileDiffStatus::Unmodified;
                let can_preview = can_preview_excerpt(&excerpt.file_path, excerpt.file_status);
                let action = hit_test_header_action_x(rel_right, can_close, can_preview);
                let file_path = excerpt.file_path.clone();
                view_click.update(cx, |this, cx| match action {
                    Some(HeaderAction::Close) => this.request_close_file(file_path.to_string(), cx),
                    Some(HeaderAction::Preview) => {
                        this.request_preview_markdown(file_path.to_string(), cx)
                    }
                    None => this.toggle_collapse(target_excerpt, cx),
                });
                cx.stop_propagation();
                return;
            }

            // Otherwise check regular visible line under cursor
            if rel_y >= 0.0 {
                let abs_y = current_scroll + f64::from(rel_y);
                let line_idx = click_dm.line_at_y(abs_y, line_height, HEADER_HEIGHT);
                if let Some(loc_idx) = click_dm.excerpt_index_for_display_line(line_idx)
                    && let Some(loc) = click_dm.excerpt_locations.get(loc_idx)
                    && loc.has_header
                    && line_idx == loc.display_range.start
                {
                    let target_excerpt = loc.excerpt_index;
                    let excerpt = &click_dm.multi_buffer.excerpts[target_excerpt];
                    let can_close = excerpt.file_status == FileDiffStatus::Unmodified;
                    let can_preview = can_preview_excerpt(&excerpt.file_path, excerpt.file_status);
                    let action = hit_test_header_action_x(rel_right, can_close, can_preview);
                    let file_path = excerpt.file_path.clone();
                    view_click.update(cx, |this, cx| match action {
                        Some(HeaderAction::Close) => {
                            this.request_close_file(file_path.to_string(), cx)
                        }
                        Some(HeaderAction::Preview) => {
                            this.request_preview_markdown(file_path.to_string(), cx)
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
                        let line_top = click_dm.y_for_line(line_idx, line_height, HEADER_HEIGHT);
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

        // 0b. Selection drag (MouseMove) & release (MouseUp)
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
                HEADER_HEIGHT,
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

        let view_header_hover = self.view.clone();
        let hover_dm = self.display_map.clone();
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
                let (hc, hp) = match hit_test_header_action_button(
                    event.position,
                    bounds,
                    current_scroll,
                    line_height,
                    &hover_dm,
                ) {
                    Some((HeaderAction::Close, file)) => (Some(file), None),
                    Some((HeaderAction::Preview, file)) => (None, Some(file)),
                    None => (None, None),
                };
                if hc.is_some() || hp.is_some() {
                    (hc, hp, None)
                } else {
                    let rel_y = f32::from(event.position.y - bounds.origin.y);
                    let rel_x = f32::from(event.position.x - bounds.origin.x);
                    let in_sticky = sticky_header_state(&hover_dm, current_scroll, line_height)
                        .is_some_and(|(_, sticky_offset_y)| {
                            rel_y >= sticky_offset_y && rel_y < sticky_offset_y + HEADER_HEIGHT
                        });
                    let abs_y = current_scroll + f64::from(rel_y);
                    if !in_sticky && rel_y >= 0.0 && abs_y < exact_content_h {
                        let line_idx = hover_dm.line_at_y(abs_y, line_height, HEADER_HEIGHT);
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

        // 1. Scroll event listener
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

                        let can_scroll_y = delta_y != 0.0 && max_scroll > 0.0;
                        let can_scroll_x = delta_x != 0.0 && max_scroll_x > 0.0;
                        if !can_scroll_y && !can_scroll_x {
                            return;
                        }

                        this.last_event_time = Some(now);
                        if can_scroll_y {
                            this.last_scroll_activity = Some(now);
                        }
                        if can_scroll_x {
                            this.last_scroll_x_activity = Some(now);
                        }

                        let next_target_y =
                            clamp_finite_f64(this.target_scroll_y - delta_y, 0.0, max_scroll);
                        this.target_scroll_y = next_target_y;

                        let next_target_x =
                            clamp_finite_f64(this.target_scroll_x - delta_x, 0.0, max_scroll_x);
                        this.target_scroll_x = next_target_x;

                        if is_pixel_delta {
                            this.current_scroll_y = next_target_y;
                            this.current_scroll_x = next_target_x;
                        }

                        cx.notify();
                        cx.stop_propagation();
                    });
                }
            }
        });

        // 2. Scrollbar dragging & click jump
        if total_content_h.is_finite() && viewport_h > 0.0 && total_content_h > viewport_h {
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
                        let progress =
                            clamp_finite_f64(this.current_scroll_y / max_scroll_f, 0.0, 1.0);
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
                            let ratio =
                                clamp_finite_f64(desired_thumb_top / track_travel, 0.0, 1.0);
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
        let (
            current_scroll,
            current_scroll_x,
            is_animating,
            scrollbar_opacity,
            scrollbar_x_opacity,
        ) = self.view.update(cx, |this, _cx| {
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
                    let fade_elapsed = (elapsed - SCROLLBAR_IDLE_TIMEOUT).as_secs_f32();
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
        });

        if is_animating {
            window.request_animation_frame();
        }

        let theme = &self.theme;
        if total_lines == 0 {
            window.paint_quad(fill(bounds, theme.bg_editor));
            return;
        }

        let line_h = px(line_height);
        let first_visible = self
            .display_map
            .line_at_y(current_scroll, line_height, HEADER_HEIGHT);

        // 4. Fill editor canvas background
        window.paint_quad(fill(bounds, theme.bg_editor));

        let code_font = font(CODE_FONT);
        let version = self.display_map.multi_buffer.version;
        let (
            selection,
            is_focused,
            cursor_visible,
            hovered_close_file,
            hovered_preview_file,
            hovered_expand_line,
            search_matches,
            current_match,
            quote_highlights,
            file_icon_painter,
        ) = {
            let v = self.view.read(cx);
            let (matches, current) = if v.search.open
                && let Some(ref res) = v.search.results
            {
                (Some(res.matches.clone()), res.current)
            } else {
                (None, None)
            };
            let qh: Vec<QuoteHighlightRange> = v
                .inline_quote_slots
                .iter()
                .map(|s| s.highlight.clone())
                .collect();
            (
                v.selection,
                v.focus_handle.is_focused(window),
                v.cursor_visible,
                v.hovered_close_file.clone(),
                v.hovered_preview_file.clone(),
                v.hovered_expand_line,
                matches,
                current,
                qh,
                v.file_icon_painter.clone(),
            )
        };
        let mut cache_ref = self.cache.borrow_mut();
        let mut max_visible_code_w: f64 = 0.0;
        let scroll_x_px = px(current_scroll_x as f32);
        let viewport_h_f64 = f64::from(f32::from(bounds.size.height));

        // 5. Render visible lines with cache lookup
        for line_idx in first_visible..total_lines {
            let line_y = self
                .display_map
                .y_for_line(line_idx, line_height, HEADER_HEIGHT)
                - current_scroll;
            if line_y >= viewport_h_f64 {
                break;
            }
            let row_h = px(self
                .display_map
                .height_for_line(line_idx, line_height, HEADER_HEIGHT));
            let exact_top = bounds.origin.y + px(line_y as f32);
            let row_bounds = Bounds::new(
                point(bounds.origin.x, exact_top),
                size(bounds.size.width, row_h),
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
                        is_dirty,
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
                        }
                    }

                    ResolvedDisplayLine::FoldGap { .. } => CachedLine::FoldGap {
                        border: theme.border.into(),
                    },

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
                            let offset_x =
                                (px(18.0) + digits_ref.width - icon_shaped.width).max(px(4.0));
                            Some((icon_shaped, offset_x))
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

                        let text_shaped =
                            shape_code_text(text, language, &code_font, theme, window);
                        let word_diff_rects =
                            if word_diff_bg.is_some() && !word_diff_ranges.is_empty() {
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

                        CachedLine::Code {
                            bg,
                            word_diff_bg,
                            word_diff_rects,
                            indicator,
                            gutter: Some(gutter_shaped),
                            text: text_shaped,
                            expand_info,
                        }
                    }
                };

                cache_ref.insert(line_idx, version, cached);
            }

            if let Some(cached) = cache_ref.get(line_idx, version) {
                match cached {
                    CachedLine::Header {
                        file_path,
                        bg,
                        border: _,
                        is_collapsed,
                        is_dirty,
                        can_close,
                        can_preview,
                        chevron_color,
                        title,
                        stats,
                    } => {
                        window.paint_quad(fill(row_bounds, *bg));
                        let is_close_hovered =
                            *can_close && hovered_close_file.as_deref() == Some(file_path.as_str());
                        let is_preview_hovered = *can_preview
                            && hovered_preview_file.as_deref() == Some(file_path.as_str());
                        paint_header_contents(
                            bounds.origin.x,
                            exact_top,
                            bounds.size.width,
                            row_h,
                            file_path,
                            *is_collapsed,
                            *is_dirty,
                            *can_close,
                            is_close_hovered,
                            *can_preview,
                            is_preview_hovered,
                            *chevron_color,
                            1.0,
                            title,
                            stats.as_ref(),
                            &code_font,
                            theme,
                            file_icon_painter.as_ref(),
                            window,
                            cx,
                        );
                    }

                    CachedLine::FoldGap { border } => {
                        let sep_y = row_bounds.origin.y + (line_h * 0.5).floor();
                        let sep_bounds = Bounds::new(
                            point(row_bounds.origin.x, sep_y),
                            size(row_bounds.size.width, px(1.0)),
                        );
                        window.paint_quad(fill(sep_bounds, *border));
                    }

                    CachedLine::InlineQuote { gutter_icon } => {
                        let gutter_bounds = Bounds::new(
                            point(row_bounds.origin.x, exact_top),
                            size(px(GUTTER_WIDTH + 2.0), line_h),
                        );
                        window.paint_quad(fill(gutter_bounds, theme.bg_editor));
                        if let Some((icon_shaped, offset_x)) = gutter_icon {
                            let _ = icon_shaped.paint(
                                point(row_bounds.origin.x + *offset_x, exact_top),
                                line_h,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    }

                    CachedLine::Code {
                        bg,
                        word_diff_bg,
                        word_diff_rects,
                        indicator,
                        gutter,
                        text,
                        expand_info,
                    } => {
                        max_visible_code_w =
                            max_visible_code_w.max(f64::from(f32::from(text.width)));

                        if let Some(bg_color) = bg {
                            window.paint_quad(fill(row_bounds, *bg_color));
                        }
                        let gutter_edge_x = row_bounds.origin.x + px(GUTTER_WIDTH + 2.0);
                        let text_origin_x = row_bounds.origin.x
                            + px(GUTTER_WIDTH + CODE_LEFT_PADDING)
                            - scroll_x_px;
                        if is_focused
                            && let Some(sel) = selection
                            && sel.is_empty()
                            && sel.head.row == line_idx
                        {
                            let code_w = (row_bounds.origin.x + row_bounds.size.width
                                - gutter_edge_x)
                                .max(px(0.0));
                            let cur_line_bounds =
                                Bounds::new(point(gutter_edge_x, exact_top), size(code_w, line_h));
                            window
                                .paint_quad(fill(cur_line_bounds, gpui::hsla(0.0, 0.0, 1.0, 0.05)));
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
                        if !quote_highlights.is_empty()
                            && let Some((ex_idx, code_off)) =
                                self.display_map.code_anchor_for_display_line(line_idx)
                        {
                            let max_x = row_bounds.origin.x + row_bounds.size.width;
                            for qh in &quote_highlights {
                                let after_start = ex_idx > qh.start_excerpt_index
                                    || (ex_idx == qh.start_excerpt_index
                                        && code_off >= qh.start_code_offset);
                                let before_end = ex_idx < qh.end_excerpt_index
                                    || (ex_idx == qh.end_excerpt_index
                                        && code_off <= qh.end_code_offset);
                                if !after_start || !before_end {
                                    continue;
                                }
                                let sx = if ex_idx == qh.start_excerpt_index
                                    && code_off == qh.start_code_offset
                                {
                                    text_origin_x + text.x_for_index(qh.start_col)
                                } else {
                                    text_origin_x
                                };
                                let ex = if ex_idx == qh.end_excerpt_index
                                    && code_off == qh.end_code_offset
                                {
                                    text_origin_x + text.x_for_index(qh.end_col)
                                } else {
                                    text_origin_x + text.width + px(6.0)
                                };
                                let cs = sx.max(gutter_edge_x).min(max_x);
                                let ce = ex.max(gutter_edge_x).min(max_x);
                                if ce > cs {
                                    let q_bounds =
                                        Bounds::new(point(cs, exact_top), size(ce - cs, line_h));
                                    window.paint_quad(fill(q_bounds, gpui::rgba(0xffc79936)));
                                    let ul_bounds = Bounds::new(
                                        point(cs, exact_top + line_h - px(1.5)),
                                        size(ce - cs, px(1.5)),
                                    );
                                    window.paint_quad(fill(ul_bounds, gpui::rgba(0xffc799b8)));
                                }
                            }
                        }
                        if let Some(ref matches) = search_matches {
                            let start_m = matches.partition_point(|m| m.row < line_idx);
                            let max_x = row_bounds.origin.x + row_bounds.size.width;
                            for (offset, m) in matches[start_m..].iter().enumerate() {
                                if m.row != line_idx {
                                    break;
                                }
                                let is_cur = current_match == Some(start_m + offset);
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
                                            size(
                                                (ex - sx) + px(2.0),
                                                (line_h - px(2.0)).max(px(1.0)),
                                            ),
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
                        if is_focused
                            && cursor_visible
                            && let Some(sel) = selection
                            && sel.head.row == line_idx
                        {
                            let cursor_x = text_origin_x + text.x_for_index(sel.head.col);
                            if cursor_x >= gutter_edge_x {
                                let cursor_bounds = Bounds::new(
                                    point(cursor_x, exact_top + px(2.0)),
                                    size(px(2.0), line_h - px(4.0)),
                                );
                                window.paint_quad(fill(cursor_bounds, theme.cursor));
                            }
                        }

                        // Paint gutter mask + indicator + line numbers on top so scrolled code never overlaps gutter
                        let gutter_bounds = Bounds::new(
                            point(row_bounds.origin.x, exact_top),
                            size(px(GUTTER_WIDTH + 2.0), line_h),
                        );
                        window.paint_quad(fill(gutter_bounds, theme.bg_editor));
                        if let Some(bg_color) = bg {
                            window.paint_quad(fill(gutter_bounds, *bg_color));
                        }
                        if let Some(ind_color) = indicator {
                            let ind_bounds = Bounds::new(
                                point(row_bounds.origin.x, exact_top),
                                size(px(3.0), line_h),
                            );
                            window.paint_quad(fill(ind_bounds, *ind_color));
                        }
                        if let Some(exp) = expand_info {
                            let is_hovered = hovered_expand_line == Some(line_idx);
                            let pill_size = px(16.0);
                            let pill_x = row_bounds.origin.x + px(3.5);
                            if is_hovered {
                                let pill_y = exact_top + (line_h - pill_size) * 0.5;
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
                                point(pill_x + pill_size * 0.5, exact_top + line_h * 0.5);
                            paint_expand_icon(icon_center, exp.direction, icon_color, window);
                        }
                        if let Some(gutter_shaped) = gutter {
                            let _ = gutter_shaped.paint(
                                point(row_bounds.origin.x + px(20.0), exact_top),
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
        }

        if !prepaint_state.slots.is_empty() {
            let slot_clip_bounds = if let Some((_, sticky_offset_y)) =
                sticky_header_state(&self.display_map, current_scroll, line_height)
            {
                let clip_top = (sticky_offset_y + HEADER_HEIGHT).max(0.0);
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

        // 6. Sticky File Header
        drop(cache_ref);
        if max_visible_code_w > 0.0 {
            self.view.update(cx, |this, _| {
                if max_visible_code_w > this.max_code_width {
                    this.max_code_width = max_visible_code_w;
                }
            });
        }
        let mut cache_ref = self.cache.borrow_mut();
        if let Some((file_idx, sticky_offset_y)) =
            sticky_header_state(&self.display_map, current_scroll, line_height)
        {
            let excerpt = &self.display_map.multi_buffer.excerpts[file_idx];
            let header_h = px(HEADER_HEIGHT);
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
                    &code_font,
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
                    clamp_finite_f32(1.0 + sticky_offset_y / (HEADER_HEIGHT * 0.45), 0.0, 1.0);
                let is_close_hovered = sticky.can_close
                    && hovered_close_file.as_deref() == Some(sticky.file_path.as_ref());
                let is_preview_hovered = sticky.can_preview
                    && hovered_preview_file.as_deref() == Some(sticky.file_path.as_ref());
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
                    &code_font,
                    theme,
                    file_icon_painter.as_ref(),
                    window,
                    cx,
                );
            }
        }

        // 7. Custom Overlay Scrollbar
        if total_lines > 0 && (scrollbar_opacity > 0.001 || scrollbar_x_opacity > 0.001) {
            let total_content_h = self.display_map.total_height(line_height, HEADER_HEIGHT);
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

            let max_code_w = self.view.read(cx).max_code_width;
            let max_x = if max_code_w.is_finite() {
                (max_code_w - code_viewport_w).max(0.0)
            } else {
                0.0
            };
            if scrollbar_x_opacity > 0.001
                && max_x > 0.0
                && f32::from(bounds.size.width).is_finite()
            {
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
}

fn shape_header_lines(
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

    let title_shaped = window.text_system().shape_line(
        SharedString::from(title_text.clone()),
        px(12.5),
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

fn shape_stats_line(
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
        px(12.0),
        &stats_runs,
        None,
    ))
}

#[allow(clippy::too_many_arguments)]
fn paint_header_contents(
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

    let mut faded_chevron = chevron_color;
    faded_chevron.a *= text_alpha;
    let title_offset_x = if let Some(paint_icon) = file_icon_painter {
        paint_chevron(
            point(origin_x + px(16.0), origin_y + line_h * 0.5),
            is_collapsed,
            faded_chevron,
            window,
        );
        let icon_size = px(13.0);
        let icon_bounds = Bounds::new(
            point(origin_x + px(28.0), origin_y + (line_h - icon_size) * 0.5),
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
        px(47.0)
    } else {
        paint_chevron(
            point(origin_x + px(17.0), origin_y + line_h * 0.5),
            is_collapsed,
            faded_chevron,
            window,
        );
        px(34.0)
    };

    let title_x = origin_x + title_offset_x;
    let name_width = title.shaped.x_for_index(title.name_len);
    let action_reserved = px(header_button_reserved(can_close, can_preview));
    let right_reserved = match stats {
        Some(s) => px(6.0) + s.shaped.width + px(10.0) + action_reserved,
        None => px(10.0) + action_reserved,
    };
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
            px(12.5),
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

        let truncated_shaped =
            window
                .text_system()
                .shape_line(SharedString::from(truncated), px(12.5), &runs, None);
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
            px(12.5),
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
        let dot_size = px(6.0);
        let max_dot_x = (origin_x + width - right_reserved - px(8.0)).max(title_x);
        let dot_x = (title_x + painted_title_w + px(8.0)).min(max_dot_x);
        let dot_bounds = Bounds::new(
            point(dot_x, origin_y + (line_h - dot_size) * 0.5),
            size(dot_size, dot_size),
        );
        let mut dot_quad = fill(dot_bounds, dot_color);
        dot_quad.corner_radii = (3.0).into();
        window.paint_quad(dot_quad);
    }

    if let Some(stats_entry) = stats {
        let min_stats_x = title_x + name_width + px(8.0);
        let right_x = (origin_x + width - px(10.0) - action_reserved - stats_entry.shaped.width)
            .max(min_stats_x);
        if right_x < origin_x + width - action_reserved {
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

    if can_preview && width > title_offset_x + action_reserved {
        let center_right = if can_close {
            PREVIEW_BTN_CENTER_RIGHT_WITH_CLOSE
        } else {
            CLOSE_BTN_CENTER_RIGHT
        };
        let center = point(origin_x + width - px(center_right), origin_y + line_h * 0.5);
        if is_preview_hovered {
            let mut hover_bg: gpui::Hsla = theme.fg_muted.into();
            hover_bg.a = 0.16 * text_alpha;
            let pill_bounds = Bounds::new(
                point(center.x - px(9.0), center.y - px(9.0)),
                size(px(18.0), px(18.0)),
            );
            let mut hover_quad = fill(pill_bounds, hover_bg);
            hover_quad.corner_radii = (4.0).into();
            window.paint_quad(hover_quad);
        }
        let mut icon_color: gpui::Hsla = if is_preview_hovered {
            theme.fg_primary.into()
        } else {
            theme.fg_muted.into()
        };
        icon_color.a *= text_alpha;
        paint_preview_icon(center, icon_color, window);
    }

    if can_close && width > title_offset_x + px(CLOSE_BTN_HIT_LEFT) {
        let center = point(
            origin_x + width - px(CLOSE_BTN_CENTER_RIGHT),
            origin_y + line_h * 0.5,
        );
        if is_close_hovered {
            let mut hover_bg: gpui::Hsla = theme.fg_muted.into();
            hover_bg.a = 0.16 * text_alpha;
            let pill_bounds = Bounds::new(
                point(center.x - px(9.0), center.y - px(9.0)),
                size(px(18.0), px(18.0)),
            );
            let mut hover_quad = fill(pill_bounds, hover_bg);
            hover_quad.corner_radii = (4.0).into();
            window.paint_quad(hover_quad);
        }
        let mut icon_color: gpui::Hsla = if is_close_hovered {
            theme.fg_primary.into()
        } else {
            theme.fg_muted.into()
        };
        icon_color.a *= text_alpha;
        paint_close_icon(center, icon_color, window);
    }
}

fn paint_close_icon(center: Point<Pixels>, color: gpui::Hsla, window: &mut Window) {
    let mut builder = PathBuilder::stroke(px(1.3));
    builder.move_to(point(center.x - px(3.5), center.y - px(3.5)));
    builder.line_to(point(center.x + px(3.5), center.y + px(3.5)));
    builder.move_to(point(center.x + px(3.5), center.y - px(3.5)));
    builder.line_to(point(center.x - px(3.5), center.y + px(3.5)));
    if let Ok(path) = builder.build() {
        window.paint_path(path, color);
    }
}

fn paint_preview_icon(center: Point<Pixels>, color: gpui::Hsla, window: &mut Window) {
    let half_w = 5.4_f32;
    let half_h = 3.2_f32;
    let steps = 10usize;
    let mut outline = PathBuilder::stroke(px(1.2));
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

    let radius = 1.5_f32;
    let mut pupil = PathBuilder::stroke(px(1.15));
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

fn sticky_header_state(
    display_map: &DisplayMap,
    current_scroll: f64,
    line_height: f32,
) -> Option<(usize, f32)> {
    let first_visible = display_map.line_at_y(current_scroll, line_height, HEADER_HEIGHT);
    let first_loc_idx = display_map.excerpt_index_for_display_line(first_visible)?;
    let header_loc_idx = (0..=first_loc_idx)
        .rev()
        .find(|&idx| display_map.excerpt_locations[idx].has_header)?;
    let header_loc = &display_map.excerpt_locations[header_loc_idx];
    let header_top =
        display_map.y_for_line(header_loc.display_range.start, line_height, HEADER_HEIGHT);
    if current_scroll <= header_top + 0.001 {
        return None;
    }

    let mut sticky_offset_y: f32 = 0.0;
    for next_loc in &display_map.excerpt_locations[(first_loc_idx + 1)..] {
        if next_loc.has_header {
            let next_header_top =
                (display_map.y_for_line(next_loc.display_range.start, line_height, HEADER_HEIGHT)
                    - current_scroll) as f32;
            if next_header_top < HEADER_HEIGHT {
                sticky_offset_y = next_header_top - HEADER_HEIGHT;
            }
            break;
        }
    }
    Some((header_loc.excerpt_index, sticky_offset_y))
}

fn hit_test_header_action_button(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    current_scroll: f64,
    line_height: f32,
    display_map: &DisplayMap,
) -> Option<(HeaderAction, String)> {
    let rel_right = f32::from((bounds.origin.x + bounds.size.width) - pos.x);
    let rel_y = f32::from(pos.y - bounds.origin.y);
    if let Some((target_excerpt, sticky_offset_y)) =
        sticky_header_state(display_map, current_scroll, line_height)
        && rel_y >= sticky_offset_y
        && rel_y < sticky_offset_y + HEADER_HEIGHT
    {
        let excerpt = &display_map.multi_buffer.excerpts[target_excerpt];
        let can_close = excerpt.file_status == FileDiffStatus::Unmodified;
        let can_preview = can_preview_excerpt(&excerpt.file_path, excerpt.file_status);
        return hit_test_header_action_x(rel_right, can_close, can_preview)
            .map(|act| (act, excerpt.file_path.to_string()));
    }

    if rel_y >= 0.0 {
        let line_idx = display_map.line_at_y(
            current_scroll + f64::from(rel_y),
            line_height,
            HEADER_HEIGHT,
        );
        if let Some(loc_idx) = display_map.excerpt_index_for_display_line(line_idx)
            && let Some(loc) = display_map.excerpt_locations.get(loc_idx)
            && loc.has_header
            && line_idx == loc.display_range.start
        {
            let excerpt = &display_map.multi_buffer.excerpts[loc.excerpt_index];
            let can_close = excerpt.file_status == FileDiffStatus::Unmodified;
            let can_preview = can_preview_excerpt(&excerpt.file_path, excerpt.file_status);
            return hit_test_header_action_x(rel_right, can_close, can_preview)
                .map(|act| (act, excerpt.file_path.to_string()));
        }
    }

    None
}

fn paint_chevron(
    center: Point<Pixels>,
    is_collapsed: bool,
    color: gpui::Hsla,
    window: &mut Window,
) {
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

fn paint_expand_icon(
    center: Point<Pixels>,
    direction: ExpandDirection,
    color: gpui::Hsla,
    window: &mut Window,
) {
    let mut builder = PathBuilder::stroke(px(1.35));
    match direction {
        ExpandDirection::Up => {
            builder.move_to(point(center.x - px(4.0), center.y - px(5.0)));
            builder.line_to(point(center.x + px(4.0), center.y - px(5.0)));
            builder.move_to(point(center.x, center.y + px(4.6)));
            builder.line_to(point(center.x, center.y - px(2.2)));
            builder.move_to(point(center.x - px(3.5), center.y + px(1.3)));
            builder.line_to(point(center.x, center.y - px(2.2)));
            builder.line_to(point(center.x + px(3.5), center.y + px(1.3)));
        }
        ExpandDirection::Down => {
            builder.move_to(point(center.x - px(4.0), center.y + px(5.0)));
            builder.line_to(point(center.x + px(4.0), center.y + px(5.0)));
            builder.move_to(point(center.x, center.y - px(4.6)));
            builder.line_to(point(center.x, center.y + px(2.2)));
            builder.move_to(point(center.x - px(3.5), center.y - px(1.3)));
            builder.line_to(point(center.x, center.y + px(2.2)));
            builder.line_to(point(center.x + px(3.5), center.y - px(1.3)));
        }
        ExpandDirection::UpAndDown => {
            builder.move_to(point(center.x - px(3.5), center.y - px(1.6)));
            builder.line_to(point(center.x, center.y - px(5.1)));
            builder.line_to(point(center.x + px(3.5), center.y - px(1.6)));
            builder.move_to(point(center.x - px(3.5), center.y + px(1.6)));
            builder.line_to(point(center.x, center.y + px(5.1)));
            builder.line_to(point(center.x + px(3.5), center.y + px(1.6)));
        }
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
        HEADER_HEIGHT,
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

    let col = if let Some(CachedLine::Code { text: shaped, .. }) = cache.get(code_row, version) {
        shaped.closest_index_for_x(rel_x)
    } else {
        let code_font = font(CODE_FONT);
        let shaped = shape_code_text(text, language, &code_font, theme, window);
        shaped.closest_index_for_x(rel_x)
    };

    Some(DisplayPoint::new(code_row, clamp_char_boundary(text, col)))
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
        px(theme.font_size),
        &runs,
        None,
    )
}

pub(crate) fn clamp_finite_f64(value: f64, min: f64, max: f64) -> f64 {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max.max(lo) } else { lo };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        lo
    }
}

fn clamp_finite_f32(value: f32, min: f32, max: f32) -> f32 {
    let lo = if min.is_finite() { min } else { 0.0 };
    let hi = if max.is_finite() { max.max(lo) } else { lo };
    if value.is_finite() {
        value.clamp(lo, hi)
    } else {
        lo
    }
}

#[cfg(test)]
mod scroll_clamp_tests {
    use super::{
        FileDiffStatus, HeaderAction, can_preview_excerpt, clamp_finite_f32, clamp_finite_f64,
        header_button_reserved, hit_test_header_action_x,
    };

    #[test]
    fn clamp_handles_nan_and_inverted_bounds() {
        assert_eq!(clamp_finite_f64(f64::NAN, 0.0, 100.0), 0.0);
        assert_eq!(clamp_finite_f64(f64::INFINITY, 0.0, 100.0), 0.0);
        assert_eq!(clamp_finite_f64(10.0, 0.0, f64::NAN), 0.0);
        assert_eq!(clamp_finite_f64(50.0, 0.0, -5.0), 0.0);
        assert_eq!(clamp_finite_f32(f32::NAN, 0.0, 1.0), 0.0);
        assert_eq!(clamp_finite_f32(0.5, 2.0, 1.0), 2.0);
    }

    #[test]
    fn header_action_hit_testing_handles_markdown_and_regular_files() {
        assert!(can_preview_excerpt("README.md", FileDiffStatus::Unmodified));
        assert!(can_preview_excerpt(
            "docs/Guide.MDX",
            FileDiffStatus::Modified
        ));
        assert!(!can_preview_excerpt(
            "docs/Removed.md",
            FileDiffStatus::Deleted
        ));
        assert!(!can_preview_excerpt(
            "src/main.rs",
            FileDiffStatus::Unmodified
        ));

        assert_eq!(header_button_reserved(true, true), 56.0);
        assert_eq!(header_button_reserved(true, false), 30.0);
        assert_eq!(header_button_reserved(false, true), 30.0);
        assert_eq!(header_button_reserved(false, false), 0.0);

        // Unmodified markdown has Close on right [8..30], Preview to its left [33..55]
        assert_eq!(
            hit_test_header_action_x(18.0, true, true),
            Some(HeaderAction::Close)
        );
        assert_eq!(
            hit_test_header_action_x(44.0, true, true),
            Some(HeaderAction::Preview)
        );
        assert_eq!(hit_test_header_action_x(64.0, true, true), None);

        // Modified markdown (no Close button) places Preview at right [8..30]
        assert_eq!(
            hit_test_header_action_x(18.0, false, true),
            Some(HeaderAction::Preview)
        );
        assert_eq!(hit_test_header_action_x(44.0, false, true), None);

        // Non-markdown file only exposes Close if unmodified
        assert_eq!(hit_test_header_action_x(44.0, true, false), None);
        assert_eq!(
            hit_test_header_action_x(18.0, true, false),
            Some(HeaderAction::Close)
        );
    }
}
