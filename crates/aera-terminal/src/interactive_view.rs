//! Interactive VT100/ANSI terminal grid renderer and keyboard/mouse input encoder.

use std::cell::RefCell;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use gpui::{
    BorderStyle, Bounds, ClipboardItem, ContentMask, Context, Corners, CursorStyle, Edges,
    FocusHandle, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollEvent, ShapedLine,
    SharedString, Styled, TextAlign, TextRun, Window, canvas, div, fill, point, px, quad, size,
};

use crate::clamp_finite_f32;
use crate::color::TerminalTheme;
use crate::pty::PtySession;
use crate::screen::{MouseFormat, MouseTrackingMode, TerminalCell, TerminalScreen};

/// Mouse button identifiers for VT/xterm mouse reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermMouseButton {
    Left = 0,
    Middle = 1,
    Right = 2,
    Release = 3,
    WheelUp = 64,
    WheelDown = 65,
}

/// Mouse interaction type for VT/xterm mouse reporting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TermMouseEventType {
    Press,
    Release,
    Drag,
    Move,
}

/// Encodes a mouse event into X10 or SGR (`?1006`) escape sequence bytes.
pub fn encode_mouse_event(
    button: TermMouseButton,
    event_type: TermMouseEventType,
    modifiers: gpui::Modifiers,
    col_1based: usize,
    row_1based: usize,
    format: MouseFormat,
) -> Option<Vec<u8>> {
    let col = col_1based.max(1);
    let row = row_1based.max(1);
    let mut code = button as usize;
    match event_type {
        TermMouseEventType::Drag => code += 32,
        TermMouseEventType::Move => code = 35,
        TermMouseEventType::Press | TermMouseEventType::Release => {}
    }
    if modifiers.shift {
        code += 4;
    }
    if modifiers.alt {
        code += 8;
    }
    if modifiers.control {
        code += 16;
    }

    match format {
        MouseFormat::Sgr => {
            let term = if event_type == TermMouseEventType::Release {
                'm'
            } else {
                'M'
            };
            Some(format!("\x1b[<{code};{col};{row}{term}").into_bytes())
        }
        MouseFormat::X10 => {
            if col > 223 || row > 223 {
                return None;
            }
            let btn_byte = if event_type == TermMouseEventType::Release {
                35u8
            } else {
                u8::try_from((32 + code).min(255)).unwrap_or(35)
            };
            Some(vec![
                0x1b,
                b'[',
                b'M',
                btn_byte,
                u8::try_from(32 + col).unwrap_or(255),
                u8::try_from(32 + row).unwrap_or(255),
            ])
        }
    }
}

/// Selection coordinates in global line-index + column space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GridPoint {
    pub line: usize,
    pub col: usize,
}

pub type RowShapeCache = Rc<RefCell<Vec<Option<(u64, ShapedLine)>>>>;

/// State for an interactive fullscreen terminal view.
#[derive(Debug)]
pub struct InteractiveState {
    pub scroll_offset: usize,
    pub selection_anchor: Option<GridPoint>,
    pub selection_head: Option<GridPoint>,
    pub is_selecting: bool,
    pub last_bounds: Bounds<Pixels>,
    pub font_size: f32,
    pub scrollbar_visible: bool,
    pub scrollbar_seq: usize,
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
            scrollbar_visible: false,
            scrollbar_seq: 0,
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
                let slice: String = line.cells[from_col..to_col].iter().map(|c| c.ch).collect();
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

/// Encodes a GPUI [`KeyDownEvent`] into VT100/xterm bytes.
pub fn encode_key_event(event: &KeyDownEvent, application_cursor_keys: bool) -> Option<Vec<u8>> {
    let ks = &event.keystroke;
    let mods = &ks.modifiers;

    // Let Cmd+ shortcuts be handled by the view (copy/paste/clear/etc.).
    if mods.platform {
        return None;
    }

    if mods.control {
        let key_lower = ks.key.to_ascii_lowercase();
        if key_lower.len() == 1 {
            let b = key_lower.as_bytes()[0];
            if b.is_ascii_lowercase() {
                return Some(vec![b - b'a' + 1]);
            }
            match b {
                b'[' => return Some(vec![0x1b]),
                b'\\' => return Some(vec![0x1c]),
                b']' => return Some(vec![0x1d]),
                b'^' | b'6' => return Some(vec![0x1e]),
                b'_' | b'-' => return Some(vec![0x1f]),
                b' ' => return Some(vec![0x00]),
                _ => {}
            }
        }
    }

    let ss3_or_csi = |ch: u8| -> Vec<u8> {
        if application_cursor_keys {
            vec![0x1b, b'O', ch]
        } else {
            vec![0x1b, b'[', ch]
        }
    };

    match ks.key.as_str() {
        "enter" => return Some(vec![b'\r']),
        "backspace" => return Some(vec![0x7f]),
        "tab" => {
            if mods.shift {
                return Some(b"\x1b[Z".to_vec());
            }
            return Some(vec![b'\t']);
        }
        "escape" => return Some(vec![0x1b]),
        "up" => return Some(ss3_or_csi(b'A')),
        "down" => return Some(ss3_or_csi(b'B')),
        "right" => return Some(ss3_or_csi(b'C')),
        "left" => return Some(ss3_or_csi(b'D')),
        "home" => return Some(b"\x1b[H".to_vec()),
        "end" => return Some(b"\x1b[F".to_vec()),
        "delete" => return Some(b"\x1b[3~".to_vec()),
        "pageup" => return Some(b"\x1b[5~".to_vec()),
        "pagedown" => return Some(b"\x1b[6~".to_vec()),
        "space" => {
            if mods.alt {
                return Some(vec![0x1b, b' ']);
            }
            return Some(vec![b' ']);
        }
        _ => {}
    }

    if let Some(ch) = &ks.key_char {
        let mut bytes = Vec::new();
        if mods.alt {
            bytes.push(0x1b);
        }
        bytes.extend_from_slice(ch.as_bytes());
        return Some(bytes);
    }

    None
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
    let scrollbar_visible = state.scrollbar_visible;
    let term_font = aera_ui::monospace_font();
    let mut prepared_rows: Vec<PreparedGridRow> = Vec::with_capacity(visible_rows);

    for row_idx in 0..visible_rows {
        let global_line = top_line + row_idx;
        let line_opt = screen.line_at(global_line);
        let row_cursor_col = if show_cursor && global_line == cursor_global_line {
            Some(cursor_x)
        } else {
            None
        };
        prepared_rows.push(prepare_grid_row(
            line_opt.map(|l| l.cells.as_slice()),
            global_line,
            selection,
            row_cursor_col,
            is_focused,
            theme,
            font_size,
            &term_font,
        ));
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
                        if cache.len() < prepared_rows.len() {
                            cache.resize(prepared_rows.len(), None);
                        }
                        for (row_idx, row) in prepared_rows.iter().enumerate() {
                            let y = origin_y + px(row_idx as f32 * line_height);
                            if y + line_h < bounds.origin.y
                                || y > bounds.origin.y + bounds.size.height
                            {
                                continue;
                            }

                            for &(col_start, col_end, bg_color) in &row.bg_quads {
                                let q_bounds = Bounds::new(
                                    point(origin_x + px(col_start as f32 * cell_w), y),
                                    size(px((col_end - col_start) as f32 * cell_w), line_h),
                                );
                                window.paint_quad(fill(q_bounds, bg_color));
                            }

                            if !row.text.is_empty() && !row.runs.is_empty() {
                                let shaped = if let Some((h, cached)) = &cache[row_idx]
                                    && *h == row.hash
                                {
                                    cached.clone()
                                } else {
                                    let s = window.text_system().shape_line(
                                        SharedString::from(row.text.clone()),
                                        px(font_size),
                                        &row.runs,
                                        None,
                                    );
                                    cache[row_idx] = Some((row.hash, s.clone()));
                                    s
                                };
                                let _ = shaped.paint(
                                    point(origin_x, y),
                                    line_h,
                                    TextAlign::Left,
                                    None,
                                    window,
                                    cx,
                                );
                            }

                            if let Some(cur) = row.cursor_col {
                                let cursor_bounds = Bounds::new(
                                    point(origin_x + px(cur as f32 * cell_w), y),
                                    size(px(cell_w), line_h),
                                );
                                if is_focused {
                                    window.paint_quad(fill(cursor_bounds, theme.cursor_color));
                                    if let Some(ch) = row.cursor_char {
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

                    if !scrollbar_visible || scrollback_len == 0 {
                        return;
                    }
                    let vp_f = f32::from(bounds.size.height);
                    if !vp_f.is_finite() || vp_f <= 16.0 {
                        return;
                    }
                    let total = (scrollback_len + visible_rows) as f32;
                    let track_h = (vp_f - 8.0).max(12.0);
                    let min_thumb = 24.0_f32.min(track_h);
                    let raw_thumb = if total > 0.0 {
                        track_h * (visible_rows as f32 / total)
                    } else {
                        track_h
                    };
                    let thumb_h = clamp_finite_f32(raw_thumb, min_thumb, track_h);
                    let max_travel = (track_h - thumb_h).max(0.0);
                    let scroll_ratio = scroll_offset as f32 / scrollback_len as f32;
                    let ratio = 1.0 - clamp_finite_f32(scroll_ratio, 0.0, 1.0);
                    let top_off = ratio * max_travel;
                    let thumb_bounds = Bounds::new(
                        point(bounds.right() - px(6.0), bounds.top() + px(4.0 + top_off)),
                        size(px(4.0), px(thumb_h)),
                    );
                    window.paint_quad(quad(
                        thumb_bounds,
                        Corners::all(px(2.0)),
                        gpui::hsla(0.0, 0.0, 0.75, 0.35),
                        Edges::default(),
                        gpui::transparent_black(),
                        BorderStyle::default(),
                    ));
                },
            )
            .size_full(),
        )
}

struct PreparedGridRow {
    hash: u64,
    text: String,
    runs: Vec<TextRun>,
    bg_quads: Vec<(usize, usize, gpui::Hsla)>,
    cursor_col: Option<usize>,
    cursor_char: Option<char>,
}

#[allow(clippy::too_many_arguments)]
fn prepare_grid_row(
    cells_opt: Option<&[TerminalCell]>,
    global_line: usize,
    selection: Option<(GridPoint, GridPoint)>,
    cursor_col: Option<usize>,
    is_focused: bool,
    theme: TerminalTheme,
    font_size: f32,
    term_font: &gpui::Font,
) -> PreparedGridRow {
    let Some(cells) = cells_opt else {
        return PreparedGridRow {
            hash: 0,
            text: String::new(),
            runs: Vec::new(),
            bg_quads: Vec::new(),
            cursor_col,
            cursor_char: None,
        };
    };

    let mut hasher = DefaultHasher::new();
    theme.is_dark.hash(&mut hasher);
    font_size.to_bits().hash(&mut hasher);

    let mut text = String::with_capacity(cells.len());
    let mut runs: Vec<TextRun> = Vec::new();
    let mut bg_quads: Vec<(usize, usize, gpui::Hsla)> = Vec::new();
    let cursor_char = cursor_col.and_then(|c| cells.get(c)).map(|cell| cell.ch);

    let mut col = 0usize;
    while col < cells.len() {
        let cell = cells[col];
        let is_selected = is_cell_selected(global_line, col, selection);

        let mut end = col + 1;
        while end < cells.len()
            && is_cell_selected(global_line, end, selection) == is_selected
            && cells[end].fg == cell.fg
            && cells[end].bg == cell.bg
            && cells[end].attrs == cell.attrs
        {
            end += 1;
        }

        let seg: String = cells[col..end].iter().map(|c| c.ch).collect();
        let is_default_bg =
            cell.bg == crate::color::TerminalColor::Default && !cell.attrs.inverse && !is_selected;
        if end == cells.len() && is_default_bg && seg.trim().is_empty() {
            break;
        }

        let (mut fg, bg) = if cell.attrs.inverse {
            (theme.resolve(cell.bg, false), theme.resolve(cell.fg, true))
        } else {
            (theme.resolve(cell.fg, true), theme.resolve(cell.bg, false))
        };
        if cell.attrs.dim {
            fg = fg.alpha(0.6);
        }

        let explicit_bg: Option<gpui::Hsla> = if is_selected {
            Some(theme.selection_background.into())
        } else if cell.bg != crate::color::TerminalColor::Default || cell.attrs.inverse {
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
        if cell.attrs.bold {
            run_font = run_font.bold();
        }
        if cell.attrs.italic {
            run_font = run_font.italic();
        }
        let underline = cell.attrs.underline.then(|| gpui::UnderlineStyle {
            thickness: px(1.0),
            color: Some(fg.into()),
            wavy: false,
        });

        let seg_len = seg.len();
        seg_len.hash(&mut hasher);
        cell.attrs.bold.hash(&mut hasher);
        cell.attrs.italic.hash(&mut hasher);
        cell.attrs.underline.hash(&mut hasher);
        fg.r.to_bits().hash(&mut hasher);
        fg.g.to_bits().hash(&mut hasher);
        fg.b.to_bits().hash(&mut hasher);
        fg.a.to_bits().hash(&mut hasher);
        text.push_str(&seg);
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

    text.hash(&mut hasher);
    let _ = is_focused;
    PreparedGridRow {
        hash: hasher.finish(),
        text,
        runs,
        bg_quads,
        cursor_col,
        cursor_char,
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
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        return true;
    }
    false
}

/// Reads clipboard text and writes it to `pty` (wrapping in bracketed paste if enabled).
pub fn paste_from_clipboard(screen: &TerminalScreen, pty: &PtySession, cx: &mut gpui::App) {
    if let Some(item) = cx.read_from_clipboard()
        && let Some(text) = item.text()
    {
        if screen.bracketed_paste {
            pty.write_str(&format!("\x1b[200~{text}\x1b[201~"));
        } else {
            pty.write_str(&text);
        }
    }
}
