//! Shared GPUI text-segment shaping, prepaint, paint, and hit-testing primitives.

use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    App, Bounds, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, PaintQuad, Pixels,
    Point, SharedString, Style, TextRun, UnderlineStyle, Window, WrappedLine, fill, point, px,
    relative, size,
};

use super::TextInputTheme;

/// Cached line wrapping and bounds for one contiguous text segment.
#[derive(Clone, Debug)]
pub struct TextSegmentLayout {
    pub range: Range<usize>,
    pub lines: Arc<Vec<WrappedLine>>,
    pub bounds: Bounds<Pixels>,
    pub line_height: Pixels,
}

/// Output produced during `Element::prepaint` for a single text segment.
pub struct PrepaintTextSegment {
    pub lines: Arc<Vec<WrappedLine>>,
    pub cursor: Option<PaintQuad>,
    pub selections: Vec<PaintQuad>,
    pub line_height: Pixels,
}

impl std::fmt::Debug for PrepaintTextSegment {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PrepaintTextSegment")
            .field("lines", &self.lines.len())
            .field("has_cursor", &self.cursor.is_some())
            .field("selections", &self.selections.len())
            .field("line_height", &self.line_height)
            .finish()
    }
}

struct CachedShapedSegment {
    wrap_width: Pixels,
    font_size: Pixels,
    lines: Arc<Vec<WrappedLine>>,
}

/// Layout-phase shaped-line cache handed from `request_layout` to `prepaint` so a text
/// segment is shaped once per frame instead of re-shaping when the final width matches.
#[derive(Default)]
pub struct TextSegmentLayoutCache {
    cached: Rc<RefCell<Option<CachedShapedSegment>>>,
}

impl std::fmt::Debug for TextSegmentLayoutCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TextSegmentLayoutCache")
            .field("populated", &self.cached.borrow().is_some())
            .finish()
    }
}

impl TextSegmentLayoutCache {
    fn take_if_matching(
        &mut self,
        wrap_width: Pixels,
        font_size: Pixels,
    ) -> Option<Arc<Vec<WrappedLine>>> {
        let mut slot = self.cached.borrow_mut();
        let entry = slot.as_ref()?;
        if (entry.wrap_width - wrap_width).abs() < px(0.5)
            && (entry.font_size - font_size).abs() < px(0.01)
        {
            slot.take().map(|e| e.lines)
        } else {
            None
        }
    }
}

/// Returns `content.clone()` (O(1)) when `seg_range` covers the full buffer; otherwise allocates a subslice.
fn slice_segment_text(content: &SharedString, seg_range: &Range<usize>) -> SharedString {
    if seg_range.start == 0 && seg_range.end == content.len() {
        content.clone()
    } else {
        content[seg_range.clone()].to_string().into()
    }
}

fn build_segment_runs(
    text_len: usize,
    seg_range: &Range<usize>,
    show_placeholder: bool,
    marked_range: Option<&Range<usize>>,
    theme: &TextInputTheme,
    font: &gpui::Font,
) -> Vec<TextRun> {
    if text_len == 0 {
        return Vec::new();
    }
    if show_placeholder {
        return vec![TextRun {
            len: text_len,
            font: font.clone(),
            color: theme.placeholder,
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
    }

    let mut runs = Vec::new();
    if let Some(marked) = marked_range {
        let overlap_start = marked.start.max(seg_range.start);
        let overlap_end = marked.end.min(seg_range.end);
        if overlap_start < overlap_end {
            if overlap_start > seg_range.start {
                runs.push(TextRun {
                    len: overlap_start - seg_range.start,
                    font: font.clone(),
                    color: theme.text,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
            runs.push(TextRun {
                len: overlap_end - overlap_start,
                font: font.clone(),
                color: theme.text,
                background_color: None,
                underline: Some(UnderlineStyle {
                    thickness: px(1.),
                    color: Some(theme.text),
                    wavy: false,
                }),
                strikethrough: None,
            });
            if overlap_end < seg_range.end {
                runs.push(TextRun {
                    len: seg_range.end - overlap_end,
                    font: font.clone(),
                    color: theme.text,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
        }
    }
    if runs.is_empty() {
        runs.push(TextRun {
            len: text_len,
            font: font.clone(),
            color: theme.text,
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    }
    runs
}

/// Requests GPUI layout for a text segment using the window's active text style and returns
/// a [`TextSegmentLayoutCache`] to reuse the shaped lines during `prepaint`.
#[allow(clippy::too_many_arguments)]
pub fn request_text_segment_layout(
    content: &SharedString,
    placeholder: &SharedString,
    seg_range: &Range<usize>,
    show_placeholder: bool,
    marked_range: Option<&Range<usize>>,
    theme: &TextInputTheme,
    window: &mut Window,
) -> (gpui::LayoutId, TextSegmentLayoutCache) {
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());
    let line_height = window.line_height();
    let font = window.text_style().font();
    let style = Style {
        size: gpui::Size {
            width: relative(1.).into(),
            height: gpui::Length::Auto,
        },
        ..Default::default()
    };

    let display_text = if show_placeholder {
        placeholder.clone()
    } else {
        slice_segment_text(content, seg_range)
    };
    let text_len = display_text.len();
    let runs = build_segment_runs(
        text_len,
        seg_range,
        show_placeholder,
        marked_range,
        theme,
        &font,
    );

    let cache = TextSegmentLayoutCache::default();
    let cache_slot = Rc::clone(&cache.cached);

    let layout_id = window.request_measured_layout(style, move |known, available, window, _| {
        let wrap_width = known
            .width
            .or(match available.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                _ => None,
            })
            .unwrap_or(px(400.))
            .max(px(40.));

        let cached_hit = {
            let slot = cache_slot.borrow();
            slot.as_ref().and_then(|entry| {
                ((entry.wrap_width - wrap_width).abs() < px(0.5)
                    && (entry.font_size - font_size).abs() < px(0.01))
                .then(|| Arc::clone(&entry.lines))
            })
        };

        let shaped = if let Some(lines) = cached_hit {
            lines
        } else {
            let lines: Arc<Vec<WrappedLine>> = if text_len == 0 {
                Arc::new(Vec::new())
            } else {
                Arc::new(
                    window
                        .text_system()
                        .shape_text(
                            display_text.clone(),
                            font_size,
                            &runs,
                            Some(wrap_width),
                            None,
                        )
                        .map_or_else(|_| Vec::new(), |v| v.into_iter().collect()),
                )
            };
            *cache_slot.borrow_mut() = Some(CachedShapedSegment {
                wrap_width,
                font_size,
                lines: Arc::clone(&lines),
            });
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
    });

    (layout_id, cache)
}

/// Prepares selection and cursor quads for a segment, reusing `layout_cache` from
/// `request_layout` whenever its wrap width and font size match `bounds`.
#[allow(clippy::too_many_arguments)]
pub fn prepaint_text_segment(
    content: &SharedString,
    placeholder: &SharedString,
    seg_range: &Range<usize>,
    show_placeholder: bool,
    marked_range: Option<&Range<usize>>,
    selected_range: &Range<usize>,
    cursor_offset: usize,
    bounds: Bounds<Pixels>,
    theme: &TextInputTheme,
    layout_cache: &mut TextSegmentLayoutCache,
    window: &mut Window,
) -> PrepaintTextSegment {
    let line_height = window.line_height();
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());
    let target_wrap_width = bounds.size.width.max(px(40.));

    // Reuse lines shaped during `request_layout` when width & font size match;
    // otherwise re-shape at exact final bounds width so cursor/selection math matches paint 1:1.
    let shaped = layout_cache
        .take_if_matching(target_wrap_width, font_size)
        .unwrap_or_else(|| {
            let display_text = if show_placeholder {
                placeholder.clone()
            } else {
                slice_segment_text(content, seg_range)
            };
            if display_text.is_empty() {
                Arc::new(Vec::new())
            } else {
                let font = window.text_style().font();
                let runs = build_segment_runs(
                    display_text.len(),
                    seg_range,
                    show_placeholder,
                    marked_range,
                    theme,
                    &font,
                );
                Arc::new(
                    window
                        .text_system()
                        .shape_text(
                            display_text,
                            font_size,
                            &runs,
                            Some(target_wrap_width),
                            None,
                        )
                        .map_or_else(|_| Vec::new(), |v| v.into_iter().collect()),
                )
            }
        });

    let mut selections = Vec::new();
    let mut cursor = None;

    if shaped.is_empty() {
        if cursor_offset >= seg_range.start && cursor_offset <= seg_range.end {
            cursor = Some(fill(
                Bounds::new(bounds.origin, size(px(2.), line_height)),
                theme.cursor,
            ));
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
                cursor = Some(fill(
                    Bounds::new(
                        point(bounds.left() + pt.x, cur_y + pt.y),
                        size(px(2.), line_height),
                    ),
                    theme.cursor,
                ));
            }

            cur_y += lh;
            byte_acc += line_len + 1;
        }
        if cursor.is_none() && cursor_offset >= seg_range.start && cursor_offset <= seg_range.end {
            cursor = Some(fill(
                Bounds::new(
                    point(bounds.left(), bounds.bottom() - line_height),
                    size(px(2.), line_height),
                ),
                theme.cursor,
            ));
        }
    }

    PrepaintTextSegment {
        lines: shaped,
        cursor,
        selections,
        line_height,
    }
}

/// Paints a prepared text segment, optionally registering the GPUI IME [`ElementInputHandler`].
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
) {
    if register_input_handler {
        window.handle_input(
            focus_handle,
            ElementInputHandler::new(bounds, entity.clone()),
            cx,
        );
    }

    for sel in prepaint.selections.drain(..) {
        window.paint_quad(sel);
    }

    let line_height = window.line_height();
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

    if focus_handle.is_focused(window)
        && cursor_visible
        && let Some(cursor) = prepaint.cursor.take()
    {
        window.paint_quad(cursor);
    }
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
                    let local_ix =
                        match line.closest_index_for_position(point(rel_x, local_y), line_height) {
                            Ok(i) | Err(i) => i,
                        };
                    return (byte_acc + local_ix).min(seg.range.end);
                }
                cur_y += h;
                byte_acc += line.len() + 1;
            }
        }
    }
    content.len()
}

/// Computes the screen-space `(x, y)` origin for a caret at byte `offset`.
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
