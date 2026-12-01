//! Shared GPUI text-segment shaping, prepaint, paint, and hit-testing primitives.

use std::ops::Range;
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

/// Requests GPUI layout for a text segment using the window's active text style.
pub fn request_text_segment_layout(
    display_text: SharedString,
    color: gpui::Hsla,
    window: &mut Window,
) -> gpui::LayoutId {
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());
    let line_height = window.line_height();
    let style = Style {
        size: gpui::Size {
            width: relative(1.).into(),
            height: gpui::Length::Auto,
        },
        ..Default::default()
    };

    let text_len = display_text.len();
    let run = TextRun {
        len: text_len,
        font: window.text_style().font(),
        color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    window.request_measured_layout(style, move |known, available, window, _| {
        let wrap_width = known
            .width
            .or(match available.width {
                gpui::AvailableSpace::Definite(w) => Some(w),
                _ => None,
            })
            .unwrap_or(px(400.))
            .max(px(40.));

        let shaped = if text_len == 0 {
            Vec::new()
        } else {
            window
                .text_system()
                .shape_text(
                    display_text.clone(),
                    font_size,
                    std::slice::from_ref(&run),
                    Some(wrap_width),
                    None,
                )
                .map_or_else(|_| Vec::new(), |v| v.into_iter().collect())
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

/// Re-shapes a segment at final `bounds` width and builds selection and cursor quads.
#[allow(clippy::too_many_arguments)]
pub fn prepaint_text_segment(
    content: &str,
    placeholder: &SharedString,
    seg_range: &Range<usize>,
    show_placeholder: bool,
    marked_range: Option<&Range<usize>>,
    selected_range: &Range<usize>,
    cursor_offset: usize,
    bounds: Bounds<Pixels>,
    theme: &TextInputTheme,
    window: &mut Window,
) -> PrepaintTextSegment {
    let line_height = window.line_height();
    let font_size = window.text_style().font_size.to_pixels(window.rem_size());

    // Re-shape at exact final bounds width so cursor/selection math matches paint 1:1.
    let shaped = if show_placeholder {
        if placeholder.is_empty() {
            Vec::new()
        } else {
            let run = TextRun {
                len: placeholder.len(),
                font: window.text_style().font(),
                color: theme.placeholder,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            window
                .text_system()
                .shape_text(
                    placeholder.clone(),
                    font_size,
                    &[run],
                    Some(bounds.size.width.max(px(40.))),
                    None,
                )
                .map_or_else(|_| Vec::new(), |v| v.into_iter().collect())
        }
    } else {
        let slice: SharedString = content[seg_range.clone()].to_string().into();
        if slice.is_empty() {
            Vec::new()
        } else {
            let mut runs = Vec::new();
            if let Some(marked) = marked_range {
                let overlap_start = marked.start.max(seg_range.start);
                let overlap_end = marked.end.min(seg_range.end);
                if overlap_start < overlap_end {
                    if overlap_start > seg_range.start {
                        runs.push(TextRun {
                            len: overlap_start - seg_range.start,
                            font: window.text_style().font(),
                            color: theme.text,
                            background_color: None,
                            underline: None,
                            strikethrough: None,
                        });
                    }
                    runs.push(TextRun {
                        len: overlap_end - overlap_start,
                        font: window.text_style().font(),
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
                            font: window.text_style().font(),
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
                    len: slice.len(),
                    font: window.text_style().font(),
                    color: theme.text,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
            window
                .text_system()
                .shape_text(
                    slice,
                    font_size,
                    &runs,
                    Some(bounds.size.width.max(px(40.))),
                    None,
                )
                .map_or_else(|_| Vec::new(), |v| v.into_iter().collect())
        }
    };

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
        for line in &shaped {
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
        lines: Arc::new(shaped),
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
