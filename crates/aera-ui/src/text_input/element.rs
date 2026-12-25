//! Shared GPUI text-segment shaping, prepaint, paint, and hit-testing primitives.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use gpui::{
    App, Bounds, Corners, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Font, Hsla,
    PaintQuad, Pixels, Point, SharedString, Style, TextRun, UnderlineStyle, Window, WrappedLine,
    fill, point, px, relative, size,
};

const CARET_WIDTH: Pixels = px(2.);
const CARET_CORNER_RADIUS: Pixels = px(1.);

#[inline]
fn caret_quad(origin: Point<Pixels>, height: Pixels, color: Hsla) -> PaintQuad {
    let mut quad = fill(Bounds::new(origin, size(CARET_WIDTH, height)), color);
    quad.corner_radii = Corners::all(CARET_CORNER_RADIUS);
    quad
}

use super::TextInputTheme;

#[inline]
pub fn empty_wrapped_lines() -> Arc<[WrappedLine]> {
    static EMPTY: LazyLock<Arc<[WrappedLine]>> = LazyLock::new(|| Arc::from(Vec::new()));
    Arc::clone(&EMPTY)
}

/// Cached line wrapping and bounds for one contiguous text segment.
#[derive(Clone, Debug)]
pub struct TextSegmentLayout {
    pub range: Range<usize>,
    pub lines: Arc<[WrappedLine]>,
    pub bounds: Bounds<Pixels>,
    pub line_height: Pixels,
}

/// Stack-friendly storage for selection highlight quads produced during `prepaint`.
///
/// Avoids heap allocations for the common 0-quad (no selection) and 1-quad (single-line
/// selection) cases while handling arbitrarily large multi-line selections cleanly.
pub enum SelectionQuads {
    Empty,
    One(PaintQuad),
    Many(Vec<PaintQuad>),
}

impl SelectionQuads {
    #[inline]
    pub fn push(&mut self, quad: PaintQuad) {
        match std::mem::replace(self, Self::Empty) {
            Self::Empty => *self = Self::One(quad),
            Self::One(first) => *self = Self::Many(vec![first, quad]),
            Self::Many(mut vec) => {
                vec.push(quad);
                *self = Self::Many(vec);
            }
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        match self {
            Self::Empty => 0,
            Self::One(_) => 1,
            Self::Many(vec) => vec.len(),
        }
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty)
    }

    #[inline]
    fn paint_all(&mut self, window: &mut Window) {
        match std::mem::replace(self, Self::Empty) {
            Self::Empty => {}
            Self::One(quad) => window.paint_quad(quad),
            Self::Many(mut vec) => {
                for quad in vec.drain(..) {
                    window.paint_quad(quad);
                }
            }
        }
    }
}

impl std::fmt::Debug for SelectionQuads {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectionQuads")
            .field("len", &self.len())
            .finish()
    }
}

/// Output produced during `Element::prepaint` for a single text segment.
pub struct PrepaintTextSegment {
    pub lines: Arc<[WrappedLine]>,
    pub cursor: Option<PaintQuad>,
    pub selections: SelectionQuads,
    pub line_height: Pixels,
    pub is_placeholder: bool,
}

impl std::fmt::Debug for PrepaintTextSegment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrepaintTextSegment")
            .field("lines", &self.lines.len())
            .field("has_cursor", &self.cursor.is_some())
            .field("selections", &self.selections.len())
            .field("line_height", &self.line_height)
            .field("is_placeholder", &self.is_placeholder)
            .finish()
    }
}

/// Cache key identifying every input that affects shaped [`WrappedLine`] geometry and run colors.
#[derive(Clone, Debug, PartialEq)]
pub struct TextShapeKey {
    pub content_revision: u64,
    pub placeholder_revision: u64,
    pub font: Font,
    pub text_color: Hsla,
    pub seg_start: u32,
    pub seg_end: u32,
    pub marked_start: u32,
    pub marked_end: u32,
    pub font_size: Pixels,
    pub wrap_width: Pixels,
    pub show_placeholder: bool,
    pub has_marked: bool,
}

impl TextShapeKey {
    #[inline]
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        content_revision: u64,
        placeholder_revision: u64,
        seg_range: &Range<usize>,
        show_placeholder: bool,
        marked_range: Option<&Range<usize>>,
        text_color: Hsla,
        font: Font,
        font_size: Pixels,
        wrap_width: Pixels,
    ) -> Self {
        let (has_marked, marked_start, marked_end) = if !show_placeholder
            && let Some(marked) = marked_range
            && marked.start.max(seg_range.start) < marked.end.min(seg_range.end)
        {
            (
                true,
                marked.start.max(seg_range.start).min(u32::MAX as usize) as u32,
                marked.end.min(seg_range.end).min(u32::MAX as usize) as u32,
            )
        } else {
            (false, 0, 0)
        };
        Self {
            content_revision,
            placeholder_revision,
            font,
            text_color,
            seg_start: seg_range.start.min(u32::MAX as usize) as u32,
            seg_end: seg_range.end.min(u32::MAX as usize) as u32,
            marked_start,
            marked_end,
            font_size,
            wrap_width,
            show_placeholder,
            has_marked,
        }
    }

    #[inline]
    fn matches_with_width(&self, other: &Self, wrap_width: Pixels) -> bool {
        self.content_revision == other.content_revision
            && (!self.show_placeholder || self.placeholder_revision == other.placeholder_revision)
            && self.seg_start == other.seg_start
            && self.seg_end == other.seg_end
            && self.show_placeholder == other.show_placeholder
            && self.has_marked == other.has_marked
            && (!self.has_marked
                || (self.marked_start == other.marked_start && self.marked_end == other.marked_end))
            && (self.wrap_width - wrap_width).abs() < px(0.5)
            && (self.font_size - other.font_size).abs() < px(0.01)
            && self.text_color == other.text_color
            && self.font == other.font
    }
}

struct CachedShapedSegment {
    key: TextShapeKey,
    lines: Arc<[WrappedLine]>,
}

#[derive(Default)]
struct TextSegmentCacheInner {
    /// 2-slot inline MRU keeps steady single-width frames zero-alloc and also prevents cache
    /// thrashing if Taffy probes at one width in `request_layout` and settles at another in `prepaint`.
    entries: [Option<CachedShapedSegment>; 2],
    shape_count: u64,
}

impl TextSegmentCacheInner {
    #[inline]
    fn get_with_width(&self, key: &TextShapeKey, wrap_width: Pixels) -> Option<Arc<[WrappedLine]>> {
        for slot in &self.entries {
            if let Some(entry) = slot
                && entry.key.matches_with_width(key, wrap_width)
            {
                return Some(Arc::clone(&entry.lines));
            }
        }
        None
    }

    #[inline]
    fn insert(&mut self, key: TextShapeKey, lines: Arc<[WrappedLine]>) {
        self.entries[1] = self.entries[0].take();
        self.entries[0] = Some(CachedShapedSegment { key, lines });
    }
}

/// Persistent shaped-line cache shared across frames and between `request_layout` and `prepaint`
/// so caret blinks, cursor movement, and selection changes incur zero `shape_text` calls.
#[derive(Clone, Default)]
pub struct TextSegmentLayoutCache {
    inner: Rc<RefCell<TextSegmentCacheInner>>,
}

impl std::fmt::Debug for TextSegmentLayoutCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.inner.borrow();
        f.debug_struct("TextSegmentLayoutCache")
            .field("populated", &inner.entries[0].is_some())
            .field("shape_count", &inner.shape_count)
            .finish()
    }
}

impl TextSegmentLayoutCache {
    /// Total number of `shape_text` invocations recorded by this cache (excluding empty fast paths).
    #[inline]
    pub fn shape_count(&self) -> u64 {
        self.inner.borrow().shape_count
    }

    #[inline]
    fn get_if_matching(&self, key: &TextShapeKey) -> Option<Arc<[WrappedLine]>> {
        self.inner.borrow().get_with_width(key, key.wrap_width)
    }

    #[inline]
    fn get_if_matching_width(
        &self,
        key: &TextShapeKey,
        wrap_width: Pixels,
    ) -> Option<Arc<[WrappedLine]>> {
        self.inner.borrow().get_with_width(key, wrap_width)
    }

    #[inline]
    fn store(&self, key: TextShapeKey, lines: Arc<[WrappedLine]>, shaped: bool) {
        let mut inner = self.inner.borrow_mut();
        if shaped {
            inner.shape_count = inner.shape_count.wrapping_add(1);
        }
        inner.insert(key, lines);
    }
}

/// Returns `content.clone()` (O(1)) when `seg_range` covers the full buffer; otherwise allocates a subslice.
#[inline]
fn slice_segment_text(content: &SharedString, seg_range: &Range<usize>) -> SharedString {
    if seg_range.is_empty() {
        SharedString::default()
    } else if seg_range.start == 0 && seg_range.end == content.len() {
        content.clone()
    } else {
        content[seg_range.clone()].to_string().into()
    }
}

enum SegmentRuns {
    Empty,
    One([TextRun; 1]),
    Two([TextRun; 2]),
    Three([TextRun; 3]),
}

impl SegmentRuns {
    #[inline]
    fn as_slice(&self) -> &[TextRun] {
        match self {
            Self::Empty => &[],
            Self::One(runs) => runs,
            Self::Two(runs) => runs,
            Self::Three(runs) => runs,
        }
    }
}

#[inline]
fn plain_run(len: usize, font: Font, color: Hsla) -> TextRun {
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    }
}

#[inline]
fn marked_run(len: usize, font: Font, color: Hsla) -> TextRun {
    TextRun {
        len,
        font,
        color,
        background_color: None,
        underline: Some(UnderlineStyle {
            thickness: px(1.),
            color: Some(color),
            wavy: false,
        }),
        strikethrough: None,
    }
}

fn build_segment_runs(
    text_len: usize,
    seg_range: &Range<usize>,
    show_placeholder: bool,
    marked_range: Option<&Range<usize>>,
    text_color: Hsla,
    font: &Font,
) -> SegmentRuns {
    if text_len == 0 {
        return SegmentRuns::Empty;
    }
    if show_placeholder {
        return SegmentRuns::One([plain_run(text_len, font.clone(), text_color)]);
    }

    if let Some(marked) = marked_range {
        let overlap_start = marked.start.max(seg_range.start);
        let overlap_end = marked.end.min(seg_range.end);
        if overlap_start < overlap_end {
            let has_pre = overlap_start > seg_range.start;
            let has_post = overlap_end < seg_range.end;
            let marked_len = overlap_end - overlap_start;
            return match (has_pre, has_post) {
                (false, false) => {
                    SegmentRuns::One([marked_run(marked_len, font.clone(), text_color)])
                }
                (true, false) => SegmentRuns::Two([
                    plain_run(overlap_start - seg_range.start, font.clone(), text_color),
                    marked_run(marked_len, font.clone(), text_color),
                ]),
                (false, true) => SegmentRuns::Two([
                    marked_run(marked_len, font.clone(), text_color),
                    plain_run(seg_range.end - overlap_end, font.clone(), text_color),
                ]),
                (true, true) => SegmentRuns::Three([
                    plain_run(overlap_start - seg_range.start, font.clone(), text_color),
                    marked_run(marked_len, font.clone(), text_color),
                    plain_run(seg_range.end - overlap_end, font.clone(), text_color),
                ]),
            };
        }
    }

    SegmentRuns::One([plain_run(text_len, font.clone(), text_color)])
}

#[allow(clippy::too_many_arguments)]
fn shape_segment_lines(
    content: &SharedString,
    placeholder: &SharedString,
    seg_range: &Range<usize>,
    show_placeholder: bool,
    marked_range: Option<&Range<usize>>,
    text_color: Hsla,
    font: &Font,
    font_size: Pixels,
    wrap_width: Pixels,
    window: &mut Window,
) -> (Arc<[WrappedLine]>, bool) {
    let display_text = if show_placeholder {
        placeholder.clone()
    } else {
        slice_segment_text(content, seg_range)
    };
    if display_text.is_empty() {
        return (empty_wrapped_lines(), false);
    }
    let runs = build_segment_runs(
        display_text.len(),
        seg_range,
        show_placeholder,
        marked_range,
        text_color,
        font,
    );
    let wrap = (!show_placeholder).then_some(wrap_width);
    let lines = window
        .text_system()
        .shape_text(display_text, font_size, runs.as_slice(), wrap, None)
        .map_or_else(|_| empty_wrapped_lines(), Arc::from_iter);
    (lines, true)
}

/// Requests GPUI layout for a text segment, checking and populating a persistent
/// [`TextSegmentLayoutCache`] so steady frames skip shaping and string slicing completely.
#[allow(clippy::too_many_arguments)]
pub fn request_text_segment_layout_with_cache(
    content: &SharedString,
    placeholder: &SharedString,
    content_revision: u64,
    placeholder_revision: u64,
    seg_range: &Range<usize>,
    show_placeholder: bool,
    marked_range: Option<&Range<usize>>,
    theme: &TextInputTheme,
    cache: &TextSegmentLayoutCache,
    window: &mut Window,
) -> gpui::LayoutId {
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());
    let line_height = window.line_height();
    let font = window.text_style().font();
    let text_color = if show_placeholder {
        theme.placeholder
    } else {
        theme.text
    };
    let style = Style {
        size: gpui::Size {
            width: relative(1.).into(),
            height: gpui::Length::Auto,
        },
        ..Default::default()
    };

    let content = content.clone();
    let placeholder = placeholder.clone();
    let seg_range = seg_range.clone();
    let marked_range = marked_range.cloned();
    let cache = cache.clone();
    let base_key = TextShapeKey::new(
        content_revision,
        placeholder_revision,
        &seg_range,
        show_placeholder,
        marked_range.as_ref(),
        text_color,
        font,
        font_size,
        px(0.),
    );

    window.request_measured_layout(style, move |known, available, window, _| {
        let wrap_width = known
            .width
            .or(match available.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                _ => None,
            })
            .unwrap_or(px(400.))
            .max(px(40.));

        let shaped = if let Some(lines) = cache.get_if_matching_width(&base_key, wrap_width) {
            lines
        } else {
            let (lines, did_shape) = shape_segment_lines(
                &content,
                &placeholder,
                &seg_range,
                show_placeholder,
                marked_range.as_ref(),
                text_color,
                &base_key.font,
                font_size,
                wrap_width,
                window,
            );
            let miss_key = TextShapeKey {
                wrap_width,
                ..base_key.clone()
            };
            cache.store(miss_key, Arc::clone(&lines), did_shape);
            lines
        };

        let total_h: Pixels = if shaped.is_empty() {
            line_height
        } else {
            shaped
                .iter()
                .map(|l| l.size(line_height).height.max(line_height))
                .fold(px(0.), |a, b| a + b)
        };
        size(wrap_width, total_h)
    })
}

/// Prepares selection and cursor quads for a segment, reusing `layout_cache` whenever key,
/// wrap width, and font size match `bounds`.
#[allow(clippy::too_many_arguments)]
pub fn prepaint_text_segment(
    content: &SharedString,
    placeholder: &SharedString,
    content_revision: u64,
    placeholder_revision: u64,
    seg_range: &Range<usize>,
    show_placeholder: bool,
    marked_range: Option<&Range<usize>>,
    selected_range: &Range<usize>,
    cursor_offset: usize,
    bounds: Bounds<Pixels>,
    theme: &TextInputTheme,
    layout_cache: &TextSegmentLayoutCache,
    window: &mut Window,
) -> PrepaintTextSegment {
    let line_height = window.line_height();
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());
    let font = window.text_style().font();
    let text_color = if show_placeholder {
        theme.placeholder
    } else {
        theme.text
    };
    let target_wrap_width = bounds.size.width.max(px(40.));

    let key = TextShapeKey::new(
        content_revision,
        placeholder_revision,
        seg_range,
        show_placeholder,
        marked_range,
        text_color,
        font.clone(),
        font_size,
        target_wrap_width,
    );

    // Reuse lines from the persistent cache when key, width, and font size match;
    // otherwise shape at the exact final bounds width so cursor/selection math matches paint 1:1.
    let shaped = if let Some(lines) = layout_cache.get_if_matching(&key) {
        lines
    } else {
        let (lines, did_shape) = shape_segment_lines(
            content,
            placeholder,
            seg_range,
            show_placeholder,
            marked_range,
            text_color,
            &font,
            font_size,
            target_wrap_width,
            window,
        );
        layout_cache.store(key, Arc::clone(&lines), did_shape);
        lines
    };

    let mut selections = SelectionQuads::Empty;
    let mut cursor = None;

    if shaped.is_empty() {
        if cursor_offset >= seg_range.start && cursor_offset <= seg_range.end {
            cursor = Some(caret_quad(bounds.origin, line_height, theme.cursor));
        }
    } else {
        let mut cur_y = bounds.top();
        let mut byte_acc = seg_range.start;
        for line in shaped.iter() {
            let line_len = line.len();
            let line_start = byte_acc;
            let line_end = (byte_acc + line_len).min(seg_range.end);
            let line_sz = line.size(line_height);
            let lh = line_sz.height.max(line_height);

            if !selected_range.is_empty()
                && selected_range.start < line_end
                && selected_range.end > line_start
            {
                let s0 = selected_range.start.max(line_start) - line_start;
                let s1 = selected_range.end.min(line_end) - line_start;
                let p0 = line.position_for_index(s0, line_height).unwrap_or_default();
                let p1 = line.position_for_index(s1, line_height).unwrap_or_default();
                if (p1.y - p0.y).abs() < px(1.) {
                    selections.push(fill(
                        Bounds::from_corners(
                            point(bounds.left() + p0.x, cur_y + p0.y),
                            point(bounds.left() + p1.x, cur_y + p0.y + line_height),
                        ),
                        theme.selection_bg,
                    ));
                } else {
                    selections.push(fill(
                        Bounds::from_corners(
                            point(bounds.left() + p0.x, cur_y + p0.y),
                            point(bounds.right(), cur_y + p0.y + line_height),
                        ),
                        theme.selection_bg,
                    ));
                    if p1.y > p0.y + line_height {
                        selections.push(fill(
                            Bounds::from_corners(
                                point(bounds.left(), cur_y + p0.y + line_height),
                                point(bounds.right(), cur_y + p1.y),
                            ),
                            theme.selection_bg,
                        ));
                    }
                    selections.push(fill(
                        Bounds::from_corners(
                            point(bounds.left(), cur_y + p1.y),
                            point(bounds.left() + p1.x, cur_y + p1.y + line_height),
                        ),
                        theme.selection_bg,
                    ));
                }
            }

            if cursor.is_none() && cursor_offset >= line_start && cursor_offset <= line_end {
                let local = cursor_offset - line_start;
                let pt = line
                    .position_for_index(local, line_height)
                    .unwrap_or_default();
                cursor = Some(caret_quad(
                    point(bounds.left() + pt.x, cur_y + pt.y),
                    line_height,
                    theme.cursor,
                ));
            }

            cur_y += lh;
            byte_acc += line_len + 1;
        }
        if cursor.is_none() && cursor_offset >= seg_range.start && cursor_offset <= seg_range.end {
            cursor = Some(caret_quad(
                point(bounds.left(), bounds.bottom() - line_height),
                line_height,
                theme.cursor,
            ));
        }
    }

    PrepaintTextSegment {
        lines: shaped,
        cursor,
        selections,
        line_height,
        is_placeholder: show_placeholder,
    }
}

#[inline]
#[must_use]
pub(crate) fn bounds_intersect_mask(bounds: Bounds<Pixels>, mask: Bounds<Pixels>) -> bool {
    let bx = f32::from(bounds.origin.x);
    let by = f32::from(bounds.origin.y);
    let bw = f32::from(bounds.size.width);
    let bh = f32::from(bounds.size.height);
    let mx = f32::from(mask.origin.x);
    let my = f32::from(mask.origin.y);
    let mw = f32::from(mask.size.width);
    let mh = f32::from(mask.size.height);
    if !bx.is_finite()
        || !by.is_finite()
        || !bw.is_finite()
        || !bh.is_finite()
        || !mx.is_finite()
        || !my.is_finite()
        || !mw.is_finite()
        || !mh.is_finite()
    {
        return false;
    }
    bw > 0.0
        && bh > 0.0
        && mw > 0.0
        && mh > 0.0
        && bx + bw > mx
        && bx < mx + mw
        && by + bh > my
        && by < my + mh
}

/// Returns `true` when `bounds` and the active content mask both have finite, non-zero area
/// and intersect.
#[must_use]
pub fn bounds_visible_in_mask(bounds: Bounds<Pixels>, window: &Window) -> bool {
    bounds_intersect_mask(bounds, window.content_mask().bounds)
}

/// Paints a prepared text segment, optionally registering the GPUI IME [`ElementInputHandler`].
///
/// Returns `Some(true)` when this segment owns the caret and its quad intersects the active
/// window content mask, `Some(false)` when this segment's caret is clipped/offscreen, or
/// `None` when the caret belongs to a different segment.
#[allow(clippy::too_many_arguments)]
pub fn paint_text_segment<V: EntityInputHandler + 'static>(
    entity: &Entity<V>,
    focus_handle: &FocusHandle,
    cursor_visible: bool,
    register_input_handler: bool,
    bounds: Bounds<Pixels>,
    prepaint: &mut PrepaintTextSegment,
    window: &mut Window,
    cx: &mut App,
) -> Option<bool> {
    if register_input_handler {
        window.handle_input(
            focus_handle,
            ElementInputHandler::new(bounds, entity.clone()),
            cx,
        );
    }

    prepaint.selections.paint_all(window);

    let line_height = window.line_height();
    let mut paint_lines = |window: &mut Window| {
        let mut cur_y = bounds.top();
        for line in prepaint.lines.iter() {
            let _ = line.paint(
                point(bounds.left(), cur_y),
                line_height,
                gpui::TextAlign::Left,
                None,
                window,
                cx,
            );
            cur_y += line.size(line_height).height.max(line_height);
        }
    };
    if prepaint.is_placeholder {
        window.with_content_mask(Some(gpui::ContentMask { bounds }), paint_lines);
    } else {
        paint_lines(window);
    }

    let caret_visible_in_mask = prepaint
        .cursor
        .as_ref()
        .map(|cursor| bounds_visible_in_mask(cursor.bounds, window));

    if focus_handle.is_focused(window)
        && cursor_visible
        && let Some(cursor) = prepaint.cursor.take()
    {
        window.paint_quad(cursor);
    }

    caret_visible_in_mask
}

/// Hit-tests `pos` within a single [`TextSegmentLayout`] and returns the nearest UTF-8 byte offset
/// clamped to `seg.range.start..=seg.range.end`.
pub fn index_for_single_segment_mouse_position(
    seg: &TextSegmentLayout,
    pos: Point<Pixels>,
    fallback_line_height: Pixels,
) -> usize {
    if seg.lines.is_empty() {
        return seg.range.start;
    }
    let line_height = if seg.line_height > px(0.) {
        seg.line_height
    } else {
        fallback_line_height
    };
    let rel_y = (pos.y - seg.bounds.top()).max(px(0.));
    let rel_x = (pos.x - seg.bounds.left()).max(px(0.));
    let mut cur_y = px(0.);
    let mut byte_acc = seg.range.start;
    let last_ix = seg.lines.len() - 1;
    for (ix, line) in seg.lines.iter().enumerate() {
        let h = line.size(line_height).height.max(line_height);
        if rel_y < cur_y + h || ix == last_ix {
            // Keep `local_y` strictly inside `[0, h)` so GPUI's `(y / line_height) as usize`
            // never steps past the last wrap boundary on an exact bottom-edge hit.
            let max_local_y = (h - px(0.001)).max(px(0.));
            let local_y = (rel_y - cur_y).clamp(px(0.), max_local_y);
            let local_ix = match line.closest_index_for_position(point(rel_x, local_y), line_height)
            {
                Ok(i) | Err(i) => i,
            };
            return (byte_acc + local_ix).min(seg.range.end);
        }
        cur_y += h;
        byte_acc += line.len() + 1;
    }
    seg.range.end
}

/// Hit-tests `pos` across cached segment layouts and returns the nearest UTF-8 byte offset.
pub fn index_for_segment_mouse_position(
    content: &str,
    layouts: &[TextSegmentLayout],
    pos: Point<Pixels>,
    fallback_line_height: Pixels,
) -> usize {
    if content.is_empty() {
        return 0;
    }
    for (seg_ix, seg) in layouts.iter().enumerate() {
        if pos.y < seg.bounds.top() {
            return if seg_ix == 0 { 0 } else { seg.range.start };
        }
        if pos.y <= seg.bounds.bottom() {
            return index_for_single_segment_mouse_position(seg, pos, fallback_line_height);
        }
    }
    content.len()
}

/// Computes the screen-space `(x, y)` origin for a caret at byte `offset` within `layouts`.
pub fn cursor_screen_pos_in_segments(
    layouts: &[TextSegmentLayout],
    offset: usize,
    fallback_line_height: Pixels,
) -> Option<(Pixels, Pixels)> {
    for seg in layouts {
        if offset >= seg.range.start && offset <= seg.range.end {
            let line_height = if seg.line_height > px(0.) {
                seg.line_height
            } else {
                fallback_line_height
            };
            let mut cur_y = seg.bounds.top();
            let mut byte_acc = seg.range.start;
            for line in seg.lines.iter() {
                let line_end = (byte_acc + line.len()).min(seg.range.end);
                if offset <= line_end {
                    let local = offset.saturating_sub(byte_acc);
                    let pt = line
                        .position_for_index(local, line_height)
                        .unwrap_or_default();
                    return Some((seg.bounds.left() + pt.x, cur_y + pt.y));
                }
                cur_y += line.size(line_height).height.max(line_height);
                byte_acc += line.len() + 1;
            }
            return Some((seg.bounds.left(), seg.bounds.top()));
        }
    }
    None
}
