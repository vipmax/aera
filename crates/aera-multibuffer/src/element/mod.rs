use crate::display::{DisplayMap, ExpandDirection, ExpandInfo, ResolvedDisplayLine};
use crate::multibuffer::{DiffLineKind, FileDiffStatus};
use crate::syntax::{SyntaxHighlighter, TokenType};
use crate::theme::MultiBufferTheme;
use crate::view::{
    DisplayPoint, MultiBufferView, PaintFileIconFn, QuoteHighlightRange, ScrollAxis, Selection,
    SelectionMode, clamp_char_boundary, is_markdown_file, prev_char_boundary, word_range_at,
};
use gpui::{
    AnyElement, App, AvailableSpace, Bounds, ContentMask, Element, Entity, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, LayoutId, PathBuilder, Pixels, Point, ShapedLine,
    SharedString, TextAlign, TextRun, Window, fill, font, point, px, size,
};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use aera_ui::{MONOSPACE_FONT as CODE_FONT, paint_chevron};

pub const HEADER_HEIGHT: f32 = 34.0;
pub const GUTTER_WIDTH: f32 = 58.0;
pub const CODE_LEFT_PADDING: f32 = 12.0;
const CLOSE_BTN_CENTER_RIGHT: f32 = 18.0;
const CLOSE_BTN_HIT_LEFT: f32 = 30.0;
const CLOSE_BTN_HIT_RIGHT: f32 = 8.0;
const PREVIEW_BTN_CENTER_RIGHT_WITH_CLOSE: f32 = 44.0;
const PREVIEW_BTN_HIT_HALF: f32 = 11.0;
const STATS_RIGHT_MARGIN: f32 = 12.0;
const STATS_GAP_BEFORE_CLOSE: f32 = 6.0;
const PREVIEW_CENTER_LEFT_OF_STATS: f32 = 16.0;

const DECAY_RATE: f32 = 32.0;
const GESTURE_ACTIVE_TIMEOUT: Duration = Duration::from_millis(150);
const VERTICAL_EDGE_RELEASE_DELAY: Duration = Duration::from_millis(350);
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

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct HeaderRightLayout {
    pub(super) close_center_right: Option<f32>,
    pub(super) preview_center_right: Option<f32>,
    pub(super) stats_right_offset: f32,
    pub(super) total_reserved: f32,
}

fn can_preview_excerpt(file_path: &str, file_status: FileDiffStatus) -> bool {
    is_markdown_file(file_path) && file_status != FileDiffStatus::Deleted
}

pub(super) fn header_right_layout(
    can_close: bool,
    can_preview: bool,
    stats_w: f32,
) -> HeaderRightLayout {
    let safe_stats_w = if stats_w.is_finite() && stats_w > 0.0 {
        stats_w
    } else {
        0.0
    };
    let close_center_right = can_close.then_some(CLOSE_BTN_CENTER_RIGHT);
    let stats_right_offset = if can_close {
        CLOSE_BTN_HIT_LEFT + STATS_GAP_BEFORE_CLOSE
    } else {
        STATS_RIGHT_MARGIN
    };

    let preview_center_right = can_preview.then_some(if safe_stats_w > 0.0 {
        stats_right_offset + safe_stats_w + PREVIEW_CENTER_LEFT_OF_STATS
    } else if can_close {
        PREVIEW_BTN_CENTER_RIGHT_WITH_CLOSE
    } else {
        CLOSE_BTN_CENTER_RIGHT
    });

    let total_reserved = if let Some(preview_center) = preview_center_right {
        preview_center + PREVIEW_BTN_HIT_HALF + 11.0
    } else if safe_stats_w > 0.0 {
        stats_right_offset + safe_stats_w + 10.0
    } else if can_close {
        CLOSE_BTN_HIT_LEFT + 10.0
    } else {
        10.0
    };

    HeaderRightLayout {
        close_center_right,
        preview_center_right,
        stats_right_offset,
        total_reserved,
    }
}

fn hit_test_header_action_x(
    rel_right: f32,
    can_close: bool,
    can_preview: bool,
    stats_w: f32,
) -> Option<HeaderAction> {
    if !rel_right.is_finite() {
        return None;
    }
    let has_stats = stats_w.is_finite() && stats_w > 0.0;
    let layout = header_right_layout(can_close, can_preview, stats_w);
    if layout.close_center_right.is_some()
        && (CLOSE_BTN_HIT_RIGHT..=CLOSE_BTN_HIT_LEFT).contains(&rel_right)
    {
        return Some(HeaderAction::Close);
    }
    if let Some(center_right) = layout.preview_center_right {
        let (right, left) = if has_stats || can_close {
            (
                center_right - PREVIEW_BTN_HIT_HALF,
                center_right + PREVIEW_BTN_HIT_HALF,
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

pub struct CachedHeader {
    pub file_path: String,
    pub bg: gpui::Hsla,
    pub border: gpui::Hsla,
    pub is_collapsed: bool,
    pub is_dirty: bool,
    pub can_close: bool,
    pub can_preview: bool,
    pub chevron_color: gpui::Hsla,
    pub title: HeaderTitle,
    pub stats: Option<HeaderStats>,
}

impl std::fmt::Debug for CachedHeader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedHeader")
            .field("file_path", &self.file_path)
            .finish_non_exhaustive()
    }
}

pub struct CachedCode {
    pub bg: Option<gpui::Hsla>,
    pub word_diff_bg: Option<gpui::Hsla>,
    pub word_diff_rects: Option<Box<[(Pixels, Pixels)]>>,
    pub indicator: Option<gpui::Hsla>,
    pub gutter: Option<ShapedLine>,
    pub text: ShapedLine,
    pub expand_info: Option<ExpandInfo>,
    pub start_lex_state: aera_syntax::LexerState,
    pub end_lex_state: aera_syntax::LexerState,
}

impl std::fmt::Debug for CachedCode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedCode").finish_non_exhaustive()
    }
}

pub enum CachedLine {
    Header(Box<CachedHeader>),
    FoldGap {
        border: gpui::Hsla,
    },
    InlineQuote {
        gutter_icon: Option<Box<(ShapedLine, Pixels)>>,
    },
    Code(Box<CachedCode>),
}

impl std::fmt::Debug for CachedLine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Header(_) => f.debug_struct("Header").finish_non_exhaustive(),
            Self::FoldGap { .. } => f.debug_struct("FoldGap").finish_non_exhaustive(),
            Self::InlineQuote { .. } => f.debug_struct("InlineQuote").finish_non_exhaustive(),
            Self::Code(_) => f.debug_struct("Code").finish_non_exhaustive(),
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
    visible_rows: Vec<paint::RowGeometry>,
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
            visible_rows: Vec::new(),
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
        self.visible_rows.clear();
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
    exact_content_h: f64,
    total_content_h: f64,
    viewport_h: f64,
    max_scroll: f64,
    code_viewport_w: f64,
    max_scroll_x: f64,
    prev_max_code_w: f64,
    current_scroll: f64,
    current_scroll_x: f64,
    is_animating: bool,
    scrollbar_opacity: f32,
    scrollbar_x_opacity: f32,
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

        let line_height = self.theme.line_height;
        let header_height = self.theme.header_height();
        let exact_content_h = self.display_map.total_height(line_height, header_height);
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

        // Clamp scroll and advance animation before laying out inline quote slots so
        // slots, code lines, and gutter icons always share the exact same scroll offset
        // within a frame (no 1-frame overlap when an embedded multibuffer grows).
        let (max_scroll_x, prev_max_code_w) = self.view.update(cx, |this, _| {
            this.last_viewport_height = viewport_h;
            if viewport_h > 0.0
                && let Some(row) = this.pending_reveal_row.take()
            {
                this.ensure_display_line_visible(row);
            }
            this.target_scroll_y = clamp_finite_f64(this.target_scroll_y, 0.0, max_scroll);
            this.current_scroll_y = clamp_finite_f64(this.current_scroll_y, 0.0, max_scroll);
            let max_x = if this.max_code_width.is_finite() {
                (this.max_code_width - code_viewport_w).max(0.0)
            } else {
                0.0
            };
            this.target_scroll_x = clamp_finite_f64(this.target_scroll_x, 0.0, max_x);
            this.current_scroll_x = clamp_finite_f64(this.current_scroll_x, 0.0, max_x);
            (max_x, this.max_code_width)
        });

        let (
            current_scroll,
            current_scroll_x,
            is_animating,
            scrollbar_opacity,
            scrollbar_x_opacity,
        ) = self.advance_scroll_animation(cx);

        let slot_specs: Vec<_> = {
            let v = self.view.read(cx);
            v.inline_quote_slots
                .iter()
                .map(|s| (s.block.id, s.block.height_in_lines, s.render.clone()))
                .collect()
        };

        let mut slots = Vec::new();
        if !slot_specs.is_empty() {
            let slot_clip_bounds = if let Some((_, sticky_offset_y)) = sticky_header_state(
                &self.display_map,
                current_scroll,
                line_height,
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
                    .y_for_line(range.start, line_height, header_height)
                    - current_scroll;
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

        MultiBufferPrepaintState {
            hitbox,
            slots,
            exact_content_h,
            total_content_h,
            viewport_h,
            max_scroll,
            code_viewport_w,
            max_scroll_x,
            prev_max_code_w,
            current_scroll,
            current_scroll_x,
            is_animating,
            scrollbar_opacity,
            scrollbar_x_opacity,
        }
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
        let line_height = self.theme.line_height;
        let total_lines = self.display_map.total_display_lines();
        let exact_content_h = prepaint_state.exact_content_h;
        let total_content_h = prepaint_state.total_content_h;
        let viewport_h = prepaint_state.viewport_h;
        let max_scroll = prepaint_state.max_scroll;
        let code_viewport_w = prepaint_state.code_viewport_w;
        let max_scroll_x = prepaint_state.max_scroll_x;
        let prev_max_code_w = prepaint_state.prev_max_code_w;

        self.register_mouse_down_handler(
            bounds,
            prepaint_state,
            exact_content_h,
            viewport_h,
            total_content_h,
            window,
        );
        self.register_selection_drag_handlers(bounds, max_scroll, max_scroll_x, window);
        self.register_hover_handler(
            bounds,
            prepaint_state,
            exact_content_h,
            viewport_h,
            total_content_h,
            window,
        );
        self.register_scroll_handler(
            &prepaint_state.hitbox,
            code_viewport_w,
            viewport_h,
            max_scroll,
            max_scroll_x,
            window,
        );
        self.register_scrollbar_handlers(bounds, max_scroll, viewport_h, total_content_h, window);

        let current_scroll = prepaint_state.current_scroll;
        let current_scroll_x = prepaint_state.current_scroll_x;
        let is_animating = prepaint_state.is_animating;
        let scrollbar_opacity = prepaint_state.scrollbar_opacity;
        let scrollbar_x_opacity = prepaint_state.scrollbar_x_opacity;

        if is_animating {
            window.request_animation_frame();
        }

        if total_lines == 0 {
            window.paint_quad(fill(bounds, self.theme.bg_editor));
            if window.is_window_active() {
                let (should_pause, has_task) = {
                    let v = self.view.read(cx);
                    let focused_with_sel =
                        v.focus_handle.is_focused(window) && v.selection.is_some();
                    if focused_with_sel {
                        v.set_blink_visible(false);
                    }
                    (focused_with_sel, v.has_blink_task())
                };
                if should_pause && has_task {
                    self.view.update(cx, |this, _| this.pause_blink_if_active());
                }
            }
            return;
        }

        let line_h = px(line_height);
        let header_height = self.theme.header_height();
        let first_visible = self
            .display_map
            .line_at_y(current_scroll, line_height, header_height);

        window.paint_quad(fill(bounds, self.theme.bg_editor));

        let mut code_font = font(CODE_FONT);
        code_font.weight = self.theme.font_weight;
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

        let sticky_header_inset = sticky_header_state(
            &self.display_map,
            current_scroll,
            line_height,
            header_height,
        )
        .map_or(px(0.0), |(_, sticky_offset_y)| {
            if sticky_offset_y.is_finite() {
                px((sticky_offset_y + header_height).max(0.0))
            } else {
                px(0.0)
            }
        });
        let content_clip_top = bounds.top() + sticky_header_inset;

        let frame_ctx = paint::PaintFrameContext {
            bounds,
            content_clip_top,
            line_h,
            scroll_x_px: px(current_scroll_x as f32),
            selection,
            is_focused,
            cursor_visible,
            hovered_close_file: hovered_close_file.as_deref(),
            hovered_preview_file: hovered_preview_file.as_deref(),
            hovered_expand_line,
            search_matches: search_matches.as_deref(),
            current_match,
            quote_highlights: &quote_highlights,
            file_icon_painter: file_icon_painter.as_ref(),
            code_font: &code_font,
            caret_painted_visible: std::cell::Cell::new(false),
        };

        let mut cache_ref = self.cache.borrow_mut();
        let mut visible_rows = std::mem::take(&mut cache_ref.visible_rows);
        visible_rows.clear();
        let mut max_visible_code_w: f64 = 0.0;
        let viewport_h_f64 = f64::from(f32::from(bounds.size.height));
        let mut lex_state =
            initial_lexer_state_for_row(&self.display_map, &cache_ref, version, first_visible);

        for line_idx in first_visible..total_lines {
            let line_y = self
                .display_map
                .y_for_line(line_idx, line_height, header_height)
                - current_scroll;
            if line_y >= viewport_h_f64 {
                break;
            }
            let row_h = px(self
                .display_map
                .height_for_line(line_idx, line_height, header_height));
            let exact_top = bounds.origin.y + px(line_y as f32);

            let cache_valid = match cache_ref.get(line_idx, version) {
                Some(CachedLine::Code(code)) if code.start_lex_state == lex_state => {
                    lex_state = code.end_lex_state;
                    true
                }
                Some(CachedLine::Header(_) | CachedLine::FoldGap { .. }) => {
                    lex_state = aera_syntax::LexerState::Normal;
                    true
                }
                Some(CachedLine::InlineQuote { .. }) => true,
                _ => false,
            };
            if !cache_valid
                && let Some(cached) =
                    self.build_cached_line(line_idx, &mut lex_state, &code_font, window)
            {
                cache_ref.insert(line_idx, version, cached);
            }

            if let Some(cached) = cache_ref.get(line_idx, version) {
                let row = paint::RowGeometry {
                    line_idx,
                    exact_top,
                    row_h,
                };
                if let CachedLine::Code(code) = cached {
                    self.paint_code_line_body(
                        row,
                        code,
                        &frame_ctx,
                        &mut max_visible_code_w,
                        window,
                        cx,
                    );
                }
                visible_rows.push(row);
            }
        }

        if let (Some(first_row), Some(last_row)) = (visible_rows.first(), visible_rows.last()) {
            let gutter_top = first_row.exact_top;
            let gutter_bottom = last_row.exact_top + last_row.row_h;
            let gutter_mask_bounds = Bounds::new(
                point(bounds.origin.x, gutter_top),
                size(
                    px(GUTTER_WIDTH + 2.0),
                    (gutter_bottom - gutter_top).max(px(0.0)),
                ),
            );
            window.paint_quad(fill(gutter_mask_bounds, self.theme.bg_editor));

            self.paint_visible_headers_and_gutter_bgs(
                &visible_rows,
                &cache_ref,
                version,
                &frame_ctx,
                window,
                cx,
            );
            self.paint_visible_gutter_foreground(
                &visible_rows,
                &cache_ref,
                version,
                &frame_ctx,
                window,
                cx,
            );
        }

        if is_focused && selection.is_some() && window.is_window_active() {
            let caret_visible = frame_ctx.caret_painted_visible.get();
            let (was_visible, has_task) = {
                let v = self.view.read(cx);
                let was_visible = v.is_caret_painted_visible();
                v.set_blink_visible(caret_visible);
                (was_visible, v.has_blink_task())
            };
            if caret_visible {
                if !was_visible || !has_task {
                    self.view
                        .update(cx, |this, cx| this.resume_blink_from_paint(window, cx));
                }
            } else if has_task {
                self.view.update(cx, |this, _| this.pause_blink_if_active());
            }
        }

        cache_ref.visible_rows = visible_rows;

        self.paint_inline_slots(bounds, prepaint_state, current_scroll, window, cx);

        drop(cache_ref);
        if max_visible_code_w > prev_max_code_w {
            self.view.update(cx, |this, _| {
                if max_visible_code_w > this.max_code_width {
                    this.max_code_width = max_visible_code_w;
                }
            });
        }

        let mut cache_ref = self.cache.borrow_mut();
        self.paint_sticky_header(
            bounds,
            current_scroll,
            version,
            &frame_ctx,
            &mut cache_ref,
            window,
            cx,
        );
        drop(cache_ref);

        self.paint_scrollbars(
            bounds,
            current_scroll,
            current_scroll_x,
            scrollbar_opacity,
            scrollbar_x_opacity,
            code_viewport_w,
            window,
            cx,
        );
    }
}

mod events;
mod helpers;
mod paint;
#[cfg(test)]
mod scroll_clamp_tests;

pub(crate) use aera_text::{clamp_finite_f32, clamp_finite_f64};
use helpers::{initial_lexer_state_for_row, sticky_header_state};
