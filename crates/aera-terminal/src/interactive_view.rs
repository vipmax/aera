//! Interactive VT100/ANSI terminal grid renderer and keyboard/mouse input encoder.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use crate::color::TerminalTheme;
use crate::pty::InteractivePtyBackend;
use crate::screen::{MouseTrackingMode, TerminalCell, TerminalScreen};
use crate::vt_input::TermMouseButton;
use gpui::{
    BorderStyle, Bounds, ClipboardItem, ContentMask, Context, Corners, CursorStyle, Edges,
    FocusHandle, FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollEvent,
    ShapedLine, SharedString, Styled, TextAlign, TextRun, Window, canvas, div, fill, point, px,
    quad, size,
};

/// Selection coordinates in global line-index + column space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridPoint {
    pub line: usize,
    pub col: usize,
}

#[derive(Debug)]
pub struct CachedGridRow {
    hash: u64,
    text: SharedString,
    runs: Vec<TextRun>,
    bg_quads: Vec<(usize, usize, gpui::Hsla)>,
    shaped: Option<ShapedLine>,
}

pub type RowShapeCache = Rc<RefCell<Vec<Option<CachedGridRow>>>>;

/// State for an interactive fullscreen terminal view.
#[derive(Debug)]
pub struct InteractiveState {
    pub scroll_offset: usize,
    pub selection_anchor: Option<GridPoint>,
    pub selection_head: Option<GridPoint>,
    pub is_selecting: bool,
    pub last_bounds: Bounds<Pixels>,
    pub font_size: f32,
    pub font_weight: FontWeight,
    pub pressed_button: Option<TermMouseButton>,
    pub scroll_remainder_px: f32,
    pub row_shape_cache: RowShapeCache,
}

impl Default for InteractiveState {
    fn default() -> Self {
        Self {
            scroll_offset: 0,
            selection_anchor: None,
            selection_head: None,
            is_selecting: false,
            last_bounds: Bounds::default(),
            font_size: 12.0,
            font_weight: FontWeight::NORMAL,
            pressed_button: None,
            scroll_remainder_px: 0.0,
            row_shape_cache: Rc::new(RefCell::new(Vec::new())),
        }
    }
}

impl InteractiveState {
    pub fn cell_width(&self) -> f32 {
        self.font_size * 0.602
    }

    pub fn line_height(&self) -> f32 {
        (self.font_size * 1.42).round()
    }

    pub fn grid_size_for_bounds(&self, bounds: Bounds<Pixels>) -> (u16, u16) {
        let pad_x = 12.0;
        let pad_y = 8.0;
        let w = (f32::from(bounds.size.width) - pad_x).max(self.cell_width());
        let h = (f32::from(bounds.size.height) - pad_y).max(self.line_height());
        let cols = (w / self.cell_width()).floor().clamp(10.0, 500.0) as u16;
        let rows = (h / self.line_height()).floor().clamp(3.0, 200.0) as u16;
        (cols, rows)
    }

    pub fn normalized_selection(&self) -> Option<(GridPoint, GridPoint)> {
        let a = self.selection_anchor?;
        let b = self.selection_head?;
        if (a.line, a.col) <= (b.line, b.col) {
            Some((a, b))
        } else {
            Some((b, a))
        }
    }

    pub fn clear_selection(&mut self) {
        self.selection_anchor = None;
        self.selection_head = None;
        self.is_selecting = false;
    }

    pub fn selected_text(&self, screen: &TerminalScreen) -> Option<String> {
        let (start, end) = self.normalized_selection()?;
        if start == end {
            return None;
        }
        let mut out = String::new();
        for line_idx in start.line..=end.line {
            let Some(line) = screen.line_at(line_idx) else {
                continue;
            };
            let from_col = if line_idx == start.line { start.col } else { 0 };
            let to_col = if line_idx == end.line {
                end.col.min(line.cells.len())
            } else {
                line.cells.len()
            };
            if from_col < to_col {
                let slice: String = line.cells[from_col..to_col]
                    .iter()
                    .map(|c| c.ch())
                    .collect();
                out.push_str(slice.trim_end());
            }
            if line_idx < end.line {
                out.push('\n');
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }

    pub fn point_to_grid(&self, pos: Point<Pixels>, screen: &TerminalScreen) -> GridPoint {
        let rel_x = (f32::from(pos.x - self.last_bounds.origin.x) - 6.0).max(0.0);
        let rel_y = (f32::from(pos.y - self.last_bounds.origin.y) - 4.0).max(0.0);
        let col = (rel_x / self.cell_width()).floor() as usize;
        let row = (rel_y / self.line_height()).floor() as usize;
        let total = screen.total_lines();
        let top_line = total
            .saturating_sub(screen.rows)
            .saturating_sub(self.scroll_offset);
        let line = (top_line + row).min(total.saturating_sub(1));
        GridPoint {
            line,
            col: col.min(screen.cols.saturating_sub(1)),
        }
    }

    pub fn point_to_1based_cell(
        &self,
        pos: Point<Pixels>,
        screen: &TerminalScreen,
    ) -> (usize, usize) {
        let rel_x = (f32::from(pos.x - self.last_bounds.origin.x) - 6.0).max(0.0);
        let rel_y = (f32::from(pos.y - self.last_bounds.origin.y) - 4.0).max(0.0);
        let col = (rel_x / self.cell_width()).floor() as usize + 1;
        let row = (rel_y / self.line_height()).floor() as usize + 1;
        (
            col.clamp(1, screen.cols.max(1)),
            row.clamp(1, screen.rows.max(1)),
        )
    }
}

/// Renders the interactive terminal grid.
#[allow(clippy::too_many_arguments)]
pub fn render_interactive_terminal<V: 'static>(
    id_seed: u64,
    screen: &TerminalScreen,
    state: &InteractiveState,
    theme: TerminalTheme,
    focus_handle: &FocusHandle,
    is_focused: bool,
    on_resize: impl Fn(u16, u16, Bounds<Pixels>, &mut Window, &mut gpui::App) + 'static,
    on_key: impl Fn(&mut V, &KeyDownEvent, &mut Window, &mut Context<V>) + 'static,
    on_scroll: impl Fn(&mut V, &ScrollEvent, &mut Window, &mut Context<V>) + 'static,
    on_mouse_down: impl Fn(&mut V, &MouseDownEvent, &mut Window, &mut Context<V>) + Copy + 'static,
    on_mouse_move: impl Fn(&mut V, &MouseMoveEvent, &mut Window, &mut Context<V>) + 'static,
    on_mouse_up: impl Fn(&mut V, &MouseUpEvent, &mut Window, &mut Context<V>) + Copy + 'static,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let total_lines = screen.total_lines();
    let visible_rows = screen.rows;
    let top_line = total_lines
        .saturating_sub(visible_rows)
        .saturating_sub(state.scroll_offset);
    let selection = state.normalized_selection();
    let line_height = state.line_height();
    let font_size = state.font_size;
    let cell_w = state.cell_width();
    let cursor_global_line = if screen.is_alternate_buffer {
        screen.cursor_y
    } else {
        screen.scrollback.len() + screen.cursor_y
    };
    let show_cursor = screen.cursor_visible && state.scroll_offset == 0;
    let cursor_x = screen.cursor_x;
    let last_cols = screen.cols as u16;
    let last_rows = screen.rows as u16;
    let state_font_size = state.font_size;
    let scrollback_len = if screen.is_alternate_buffer {
        0
    } else {
        screen.scrollback.len()
    };
    let scroll_offset = state.scroll_offset;
    let line_height_f = line_height;
    let mut term_font = aera_ui::monospace_font();
    term_font.weight = state.font_weight;
    let mut paint_rows: Vec<(Option<usize>, Option<char>)> = Vec::with_capacity(visible_rows);
    {
        let mut cache = state.row_shape_cache.borrow_mut();
        if cache.len() < visible_rows {
            cache.resize_with(visible_rows, || None);
        }
        for row_idx in 0..visible_rows {
            let global_line = top_line + row_idx;
            let line_opt = screen.line_at(global_line);
            let cells_opt = line_opt.map(|l| l.cells.as_slice());
            let row_cursor_col = if show_cursor && global_line == cursor_global_line {
                Some(cursor_x)
            } else {
                None
            };
            let cursor_char = row_cursor_col.and_then(|c| {
                cells_opt
                    .and_then(|cells| cells.get(c))
                    .map(|cell| cell.ch())
            });
            paint_rows.push((row_cursor_col, cursor_char));

            let row_hash = row_render_hash(
                cells_opt,
                global_line,
                selection,
                theme.is_dark,
                font_size,
                state.font_weight,
            );
            let is_hit = cache[row_idx]
                .as_ref()
                .is_some_and(|entry| entry.hash == row_hash);
            if !is_hit {
                cache[row_idx] = Some(prepare_cached_grid_row(
                    row_hash,
                    cells_opt,
                    global_line,
                    selection,
                    theme,
                    &term_font,
                ));
            }
        }
    }

    let prev_bounds = state.last_bounds;
    let row_shape_cache = state.row_shape_cache.clone();
    let cursor_style = if screen.mouse_tracking_mode == MouseTrackingMode::None {
        CursorStyle::IBeam
    } else {
        CursorStyle::PointingHand
    };

    div()
        .id(("interactive-term", id_seed))
        .relative()
        .size_full()
        .bg(theme.background)
        .overflow_hidden()
        .cursor(cursor_style)
        .track_focus(focus_handle)
        .on_key_down(cx.listener(move |this, ev, window, cx| on_key(this, ev, window, cx)))
        .on_scroll(cx.listener(move |this, ev, window, cx| on_scroll(this, ev, window, cx)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, ev, window, cx| on_mouse_down(this, ev, window, cx)),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(move |this, ev, window, cx| on_mouse_down(this, ev, window, cx)),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |this, ev, window, cx| on_mouse_down(this, ev, window, cx)),
        )
        .on_mouse_move(cx.listener(move |this, ev, window, cx| on_mouse_move(this, ev, window, cx)))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(move |this, ev, window, cx| on_mouse_up(this, ev, window, cx)),
        )
        .on_mouse_up(
            MouseButton::Right,
            cx.listener(move |this, ev, window, cx| on_mouse_up(this, ev, window, cx)),
        )
        .on_mouse_up(
            MouseButton::Middle,
            cx.listener(move |this, ev, window, cx| on_mouse_up(this, ev, window, cx)),
        )
        .child(
            canvas(
                move |bounds, window, cx| {
                    let temp_state = InteractiveState {
                        font_size: state_font_size,
                        ..InteractiveState::default()
                    };
                    let (cols, rows) = temp_state.grid_size_for_bounds(bounds);
                    if cols != last_cols || rows != last_rows || bounds != prev_bounds {
                        on_resize(cols, rows, bounds, window, cx);
                    }
                    bounds
                },
                move |bounds, _, window, cx| {
                    let origin_x = bounds.origin.x + px(6.0);
                    let origin_y = bounds.origin.y + px(4.0);
                    let line_h = px(line_height);

                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        let mut cache = row_shape_cache.borrow_mut();
                        for (row_idx, &(cursor_col, cursor_char)) in paint_rows.iter().enumerate() {
                            let y = origin_y + px(row_idx as f32 * line_height);
                            if y + line_h < bounds.origin.y
                                || y > bounds.origin.y + bounds.size.height
                            {
                                continue;
                            }

                            if let Some(Some(entry)) = cache.get_mut(row_idx) {
                                for &(col_start, col_end, bg_color) in &entry.bg_quads {
                                    let q_bounds = Bounds::new(
                                        point(origin_x + px(col_start as f32 * cell_w), y),
                                        size(px((col_end - col_start) as f32 * cell_w), line_h),
                                    );
                                    window.paint_quad(fill(q_bounds, bg_color));
                                }

                                if entry.shaped.is_none()
                                    && !entry.text.is_empty()
                                    && !entry.runs.is_empty()
                                {
                                    let text = std::mem::take(&mut entry.text);
                                    let runs = std::mem::take(&mut entry.runs);
                                    entry.shaped = Some(window.text_system().shape_line(
                                        text,
                                        px(font_size),
                                        &runs,
                                        None,
                                    ));
                                }

                                if let Some(shaped) = &entry.shaped {
                                    let _ = shaped.paint(
                                        point(origin_x, y),
                                        line_h,
                                        TextAlign::Left,
                                        None,
                                        window,
                                        cx,
                                    );
                                }
                            }

                            if let Some(cur) = cursor_col {
                                let cursor_bounds = Bounds::new(
                                    point(origin_x + px(cur as f32 * cell_w), y),
                                    size(px(cell_w), line_h),
                                );
                                if is_focused {
                                    window.paint_quad(fill(cursor_bounds, theme.cursor_color));
                                    if let Some(ch) = cursor_char {
                                        let ch_str = ch.to_string();
                                        let run = TextRun {
                                            len: ch_str.len(),
                                            font: term_font.clone(),
                                            color: theme.background.into(),
                                            background_color: None,
                                            underline: None,
                                            strikethrough: None,
                                        };
                                        let shaped_cur = window.text_system().shape_line(
                                            SharedString::from(ch_str),
                                            px(font_size),
                                            &[run],
                                            None,
                                        );
                                        let _ = shaped_cur.paint(
                                            cursor_bounds.origin,
                                            line_h,
                                            TextAlign::Left,
                                            None,
                                            window,
                                            cx,
                                        );
                                    }
                                } else {
                                    window.paint_quad(quad(
                                        cursor_bounds,
                                        Corners::default(),
                                        gpui::transparent_black(),
                                        Edges::all(px(1.0)),
                                        theme.cursor_color,
                                        BorderStyle::default(),
                                    ));
                                }
                            }
                        }
                    });
                },
            )
            .size_full(),
        )
        .child(
            aera_ui::OverlayScrollbar::custom(
                ("interactive-term-sb", id_seed),
                gpui::hsla(0.0, 0.0, 0.75, 0.35),
                move || {
                    if scrollback_len == 0 {
                        (0.0, 0.0)
                    } else {
                        let max_f = (scrollback_len as f32) * line_height_f;
                        let cur_f =
                            (scrollback_len.saturating_sub(scroll_offset) as f32) * line_height_f;
                        (max_f, cur_f)
                    }
                },
            )
            .thumb_width(4.0)
            .inset_right(6.0)
            .inset_vertical(4.0)
            .min_thumb(24.0),
        )
}

#[inline]
fn selection_cols_for_line(
    line: usize,
    max_cols: usize,
    selection: Option<(GridPoint, GridPoint)>,
) -> Option<(usize, usize)> {
    let (start, end) = selection?;
    if line < start.line || line > end.line {
        return None;
    }
    let from = if line == start.line { start.col } else { 0 };
    let to = if line == end.line {
        end.col.min(max_cols)
    } else {
        max_cols
    };
    (from < to).then_some((from, to))
}

fn row_render_hash(
    cells_opt: Option<&[TerminalCell]>,
    global_line: usize,
    selection: Option<(GridPoint, GridPoint)>,
    is_dark: bool,
    font_size: f32,
    font_weight: FontWeight,
) -> u64 {
    let Some(cells) = cells_opt else {
        return 0;
    };
    let mut hasher = DefaultHasher::new();
    is_dark.hash(&mut hasher);
    font_size.to_bits().hash(&mut hasher);
    font_weight.0.to_bits().hash(&mut hasher);
    let sel_cols = selection_cols_for_line(global_line, cells.len(), selection);
    sel_cols.hash(&mut hasher);

    let mut effective_len = cells.len();
    while effective_len > 0 {
        let idx = effective_len - 1;
        let c = cells[idx];
        let is_sel = sel_cols.is_some_and(|(s, e)| idx >= s && idx < e);
        let is_default_blank = c.ch() == ' '
            && c.bg == crate::color::TerminalColor::Default
            && !c.attrs().inverse()
            && !is_sel;
        if is_default_blank {
            effective_len -= 1;
        } else {
            break;
        }
    }
    effective_len.hash(&mut hasher);
    cells[..effective_len].hash(&mut hasher);
    hasher.finish() | 1
}

fn prepare_cached_grid_row(
    hash: u64,
    cells_opt: Option<&[TerminalCell]>,
    global_line: usize,
    selection: Option<(GridPoint, GridPoint)>,
    theme: TerminalTheme,
    term_font: &gpui::Font,
) -> CachedGridRow {
    let Some(cells) = cells_opt else {
        return CachedGridRow {
            hash,
            text: SharedString::default(),
            runs: Vec::new(),
            bg_quads: Vec::new(),
            shaped: None,
        };
    };

    let mut text = String::with_capacity(cells.len());
    let mut runs: Vec<TextRun> = Vec::new();
    let mut bg_quads: Vec<(usize, usize, gpui::Hsla)> = Vec::new();

    let mut col = 0usize;
    while col < cells.len() {
        let cell = cells[col];
        let attrs = cell.attrs();
        let is_selected = is_cell_selected(global_line, col, selection);

        let mut end = col + 1;
        while end < cells.len()
            && is_cell_selected(global_line, end, selection) == is_selected
            && cells[end].fg == cell.fg
            && cells[end].bg == cell.bg
            && cells[end].attrs() == attrs
        {
            end += 1;
        }

        let is_default_bg =
            cell.bg == crate::color::TerminalColor::Default && !attrs.inverse() && !is_selected;
        if end == cells.len()
            && is_default_bg
            && cells[col..end].iter().all(|c| c.ch().is_whitespace())
        {
            break;
        }

        let (mut fg, bg) = if attrs.inverse() {
            (theme.resolve(cell.bg, false), theme.resolve(cell.fg, true))
        } else {
            (theme.resolve(cell.fg, true), theme.resolve(cell.bg, false))
        };
        if attrs.dim() {
            fg = fg.alpha(0.6);
        }

        let explicit_bg: Option<gpui::Hsla> = if is_selected {
            Some(theme.selection_background.into())
        } else if cell.bg != crate::color::TerminalColor::Default || attrs.inverse() {
            Some(bg.into())
        } else {
            None
        };
        if let Some(bg_hsla) = explicit_bg {
            if let Some(last) = bg_quads.last_mut()
                && last.1 == col
                && last.2 == bg_hsla
            {
                last.1 = end;
            } else {
                bg_quads.push((col, end, bg_hsla));
            }
        }

        let mut run_font = term_font.clone();
        if attrs.bold() {
            run_font = run_font.bold();
        }
        if attrs.italic() {
            run_font = run_font.italic();
        }
        let underline = attrs.underline().then(|| gpui::UnderlineStyle {
            thickness: px(1.0),
            color: Some(fg.into()),
            wavy: false,
        });

        let seg_start = text.len();
        for c in &cells[col..end] {
            text.push(c.ch());
        }
        let seg_len = text.len() - seg_start;
        runs.push(TextRun {
            len: seg_len,
            font: run_font,
            color: fg.into(),
            background_color: None,
            underline,
            strikethrough: None,
        });

        col = end;
    }

    CachedGridRow {
        hash,
        text: SharedString::from(text),
        runs,
        bg_quads,
        shaped: None,
    }
}

fn is_cell_selected(line: usize, col: usize, selection: Option<(GridPoint, GridPoint)>) -> bool {
    let Some((start, end)) = selection else {
        return false;
    };
    if line < start.line || line > end.line {
        return false;
    }
    if line == start.line && line == end.line {
        col >= start.col && col < end.col
    } else if line == start.line {
        col >= start.col
    } else if line == end.line {
        col < end.col
    } else {
        true
    }
}

/// Copies `text` to the system clipboard, or copies the selected text from `screen`.
pub fn copy_selection_to_clipboard(
    state: &InteractiveState,
    screen: &TerminalScreen,
    cx: &mut gpui::App,
) -> bool {
    if let Some(text) = state.selected_text(screen) {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(text),
        );
        return true;
    }
    false
}

/// Reads clipboard text and writes it to `pty` (wrapping in bracketed paste if enabled).
pub fn paste_from_clipboard(
    screen: &TerminalScreen,
    pty: &dyn InteractivePtyBackend,
    cx: &mut gpui::App,
) {
    if let Some(item) = cx.read_clipboard(gpui::ClipboardKind::Standard)
        && let Some(text) = item.text()
    {
        if screen.bracketed_paste {
            let wrapped = format!("\x1b[200~{text}\x1b[201~");
            pty.write_bytes(wrapped.as_bytes());
        } else {
            pty.write_bytes(text.as_bytes());
        }
    }
}
