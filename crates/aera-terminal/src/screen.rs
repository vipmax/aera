//! VT100/ANSI terminal screen grid, scrollback, and escape sequence performer.

use std::collections::VecDeque;

use vte::{Params, Perform};

use crate::color::TerminalColor;

const MAX_SCROLLBACK: usize = 5000;

/// Active mouse tracking mode enabled by the running terminal program.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseTrackingMode {
    #[default]
    None,
    X10,         // ?9
    Normal,      // ?1000
    ButtonEvent, // ?1002
    AnyEvent,    // ?1003
}

/// Encoding format for reporting mouse coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MouseFormat {
    #[default]
    X10,
    Sgr, // ?1006
}

/// Character cell attributes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct CellAttributes {
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub strikethrough: bool,
}

/// A single character cell on the terminal screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TerminalCell {
    pub ch: char,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub attrs: CellAttributes,
}

impl Default for TerminalCell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: TerminalColor::Default,
            bg: TerminalColor::Default,
            attrs: CellAttributes::default(),
        }
    }
}

/// A horizontal row of cells on the terminal screen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalLine {
    pub cells: Vec<TerminalCell>,
}

impl TerminalLine {
    pub fn new(cols: usize) -> Self {
        Self::new_with(cols, TerminalCell::default())
    }

    pub fn new_with(cols: usize, blank: TerminalCell) -> Self {
        Self {
            cells: vec![blank; cols.max(1)],
        }
    }

    pub fn resize(&mut self, new_cols: usize) {
        let target = new_cols.max(1);
        if self.cells.len() < target {
            self.cells.resize(target, TerminalCell::default());
        } else if self.cells.len() > target {
            self.cells.truncate(target);
        }
    }

    pub fn clear(&mut self) {
        self.clear_with(TerminalCell::default());
    }

    pub fn clear_with(&mut self, blank: TerminalCell) {
        self.cells.fill(blank);
    }

    /// Plain text representation trimming trailing default spaces.
    pub fn plain_text(&self) -> String {
        let mut end = self.cells.len();
        while end > 0
            && self.cells[end - 1].ch == ' '
            && self.cells[end - 1].bg == TerminalColor::Default
        {
            end -= 1;
        }
        self.cells[..end].iter().map(|c| c.ch).collect()
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct SavedCursor {
    x: usize,
    y: usize,
    fg: TerminalColor,
    bg: TerminalColor,
    attrs: CellAttributes,
}

/// Manages the 2D terminal grid, scrollback, alternate screen, and cursor state.
#[derive(Debug)]
pub struct TerminalScreen {
    pub cols: usize,
    pub rows: usize,
    pub lines: Vec<TerminalLine>,
    pub scrollback: VecDeque<TerminalLine>,
    pub max_scrollback: usize,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub cursor_visible: bool,
    pub is_alternate_buffer: bool,
    pub application_cursor_keys: bool,
    pub bracketed_paste: bool,
    pub mouse_tracking_mode: MouseTrackingMode,
    pub mouse_format: MouseFormat,
    pub synchronized_output: bool,
    pub title: String,
    pub pending_responses: Vec<Vec<u8>>,

    current_fg: TerminalColor,
    current_bg: TerminalColor,
    current_attrs: CellAttributes,
    scroll_top: usize,
    scroll_bottom: usize,
    saved_cursor: SavedCursor,
    wrap_next: bool,
    last_printed_char: Option<char>,

    primary_lines: Option<Vec<TerminalLine>>,
    primary_cursor: Option<SavedCursor>,
}

impl TerminalScreen {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            lines: vec![TerminalLine::new(cols); rows],
            scrollback: VecDeque::new(),
            max_scrollback: MAX_SCROLLBACK,
            cursor_x: 0,
            cursor_y: 0,
            cursor_visible: true,
            is_alternate_buffer: false,
            application_cursor_keys: false,
            bracketed_paste: false,
            mouse_tracking_mode: MouseTrackingMode::None,
            mouse_format: MouseFormat::X10,
            synchronized_output: false,
            title: String::new(),
            pending_responses: Vec::new(),
            current_fg: TerminalColor::Default,
            current_bg: TerminalColor::Default,
            current_attrs: CellAttributes::default(),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            saved_cursor: SavedCursor::default(),
            wrap_next: false,
            last_printed_char: None,
            primary_lines: None,
            primary_cursor: None,
        }
    }

    pub fn resize(&mut self, new_cols: usize, new_rows: usize) {
        let new_cols = new_cols.max(1);
        let new_rows = new_rows.max(1);
        if self.cols == new_cols && self.rows == new_rows {
            return;
        }
        for line in &mut self.lines {
            line.resize(new_cols);
        }
        if new_rows > self.rows {
            while self.lines.len() < new_rows {
                self.lines.push(TerminalLine::new(new_cols));
            }
        } else if new_rows < self.rows {
            let excess = self.rows - new_rows;
            if !self.is_alternate_buffer {
                for _ in 0..excess {
                    if self.cursor_y < self.lines.len() - 1 {
                        self.lines.pop();
                    } else {
                        let top = self.lines.remove(0);
                        self.push_scrollback(top);
                        self.cursor_y = self.cursor_y.saturating_sub(1);
                    }
                }
            } else {
                self.lines.truncate(new_rows);
            }
        }
        self.cols = new_cols;
        self.rows = new_rows;
        self.scroll_top = 0;
        self.scroll_bottom = new_rows - 1;
        self.cursor_x = self.cursor_x.min(new_cols - 1);
        self.cursor_y = self.cursor_y.min(new_rows - 1);
        self.wrap_next = false;
    }

    pub fn clear_all(&mut self) {
        for line in &mut self.lines {
            line.clear();
        }
        if !self.is_alternate_buffer {
            self.scrollback.clear();
        }
        self.cursor_x = 0;
        self.cursor_y = 0;
        self.wrap_next = false;
        self.synchronized_output = false;
        self.last_printed_char = None;
    }

    /// Total number of lines (scrollback + active grid).
    pub fn total_lines(&self) -> usize {
        if self.is_alternate_buffer {
            self.rows
        } else {
            self.scrollback.len() + self.rows
        }
    }

    /// Gets a line by global index (`0` = oldest scrollback line).
    pub fn line_at(&self, index: usize) -> Option<&TerminalLine> {
        if self.is_alternate_buffer {
            self.lines.get(index)
        } else if index < self.scrollback.len() {
            self.scrollback.get(index)
        } else {
            self.lines.get(index - self.scrollback.len())
        }
    }

    pub fn drain_responses(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.pending_responses)
    }

    fn push_scrollback(&mut self, line: TerminalLine) {
        if self.max_scrollback == 0 {
            return;
        }
        if self.scrollback.len() >= self.max_scrollback {
            self.scrollback.pop_front();
        }
        self.scrollback.push_back(line);
    }

    fn scroll_up_region(&mut self, count: usize) {
        let top = self.scroll_top.min(self.rows.saturating_sub(1));
        let bottom = self.scroll_bottom.min(self.rows.saturating_sub(1));
        if top >= bottom {
            return;
        }
        let count = count.min(bottom - top + 1);
        let blank = self.erase_cell();
        for _ in 0..count {
            let removed = self.lines.remove(top);
            if top == 0 && !self.is_alternate_buffer {
                self.push_scrollback(removed);
            }
            self.lines
                .insert(bottom, TerminalLine::new_with(self.cols, blank));
        }
    }

    fn scroll_down_region(&mut self, count: usize) {
        let top = self.scroll_top.min(self.rows.saturating_sub(1));
        let bottom = self.scroll_bottom.min(self.rows.saturating_sub(1));
        if top >= bottom {
            return;
        }
        let count = count.min(bottom - top + 1);
        let blank = self.erase_cell();
        for _ in 0..count {
            self.lines.remove(bottom);
            self.lines
                .insert(top, TerminalLine::new_with(self.cols, blank));
        }
    }

    fn line_feed(&mut self) {
        self.wrap_next = false;
        if self.cursor_y == self.scroll_bottom {
            self.scroll_up_region(1);
        } else if self.cursor_y + 1 < self.rows {
            self.cursor_y += 1;
        }
    }

    fn reverse_index(&mut self) {
        self.wrap_next = false;
        if self.cursor_y == self.scroll_top {
            self.scroll_down_region(1);
        } else if self.cursor_y > 0 {
            self.cursor_y -= 1;
        }
    }

    fn enter_alternate_buffer(&mut self) {
        if self.is_alternate_buffer {
            return;
        }
        self.primary_lines = Some(std::mem::replace(
            &mut self.lines,
            vec![TerminalLine::new(self.cols); self.rows],
        ));
        self.primary_cursor = Some(SavedCursor {
            x: self.cursor_x,
            y: self.cursor_y,
            fg: self.current_fg,
            bg: self.current_bg,
            attrs: self.current_attrs,
        });
        self.is_alternate_buffer = true;
        self.cursor_x = 0;
        self.cursor_y = 0;
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.wrap_next = false;
        self.synchronized_output = false;
        self.last_printed_char = None;
    }

    fn leave_alternate_buffer(&mut self) {
        if !self.is_alternate_buffer {
            return;
        }
        self.is_alternate_buffer = false;
        if let Some(mut primary) = self.primary_lines.take() {
            for line in &mut primary {
                line.resize(self.cols);
            }
            while primary.len() < self.rows {
                primary.push(TerminalLine::new(self.cols));
            }
            primary.truncate(self.rows);
            self.lines = primary;
        }
        if let Some(saved) = self.primary_cursor.take() {
            self.cursor_x = saved.x.min(self.cols - 1);
            self.cursor_y = saved.y.min(self.rows - 1);
            self.current_fg = saved.fg;
            self.current_bg = saved.bg;
            self.current_attrs = saved.attrs;
        }
        self.scroll_top = 0;
        self.scroll_bottom = self.rows - 1;
        self.wrap_next = false;
        self.synchronized_output = false;
        self.last_printed_char = None;
    }

    fn apply_sgr(&mut self, params: &Params) {
        let mut iter = params.iter();
        if params.is_empty() {
            self.reset_sgr();
            return;
        }
        while let Some(param) = iter.next() {
            let code = param[0];
            match code {
                0 => self.reset_sgr(),
                1 => self.current_attrs.bold = true,
                2 => self.current_attrs.dim = true,
                3 => self.current_attrs.italic = true,
                4 => {
                    self.current_attrs.underline = !(param.len() > 1 && param[1] == 0);
                }
                7 => self.current_attrs.inverse = true,
                9 => self.current_attrs.strikethrough = true,
                22 => {
                    self.current_attrs.bold = false;
                    self.current_attrs.dim = false;
                }
                23 => self.current_attrs.italic = false,
                24 => self.current_attrs.underline = false,
                27 => self.current_attrs.inverse = false,
                29 => self.current_attrs.strikethrough = false,
                30..=37 => {
                    self.current_fg = TerminalColor::Indexed(u8::try_from(code - 30).unwrap_or(7));
                }
                38 => {
                    if let Some(color) = if param.len() > 1 {
                        Self::parse_extended_color_subparams(param)
                    } else {
                        Self::parse_extended_color(&mut iter)
                    } {
                        self.current_fg = color;
                    }
                }
                39 => self.current_fg = TerminalColor::Default,
                40..=47 => {
                    self.current_bg = TerminalColor::Indexed(u8::try_from(code - 40).unwrap_or(0));
                }
                48 => {
                    if let Some(color) = if param.len() > 1 {
                        Self::parse_extended_color_subparams(param)
                    } else {
                        Self::parse_extended_color(&mut iter)
                    } {
                        self.current_bg = color;
                    }
                }
                49 => self.current_bg = TerminalColor::Default,
                90..=97 => {
                    self.current_fg =
                        TerminalColor::Indexed(u8::try_from(code - 90 + 8).unwrap_or(15));
                }
                100..=107 => {
                    self.current_bg =
                        TerminalColor::Indexed(u8::try_from(code - 100 + 8).unwrap_or(8));
                }
                _ => {}
            }
        }
    }

    fn parse_extended_color_subparams(sub: &[u16]) -> Option<TerminalColor> {
        let mode = *sub.get(1)?;
        match mode {
            5 => {
                let idx = *sub.get(2)?;
                Some(TerminalColor::Indexed(
                    u8::try_from(idx.min(255)).unwrap_or(0),
                ))
            }
            2 => {
                // ITU T.416 allows either 38:2:cs:r:g:b (len >= 6) or 38:2:r:g:b (len == 5)
                let (r, g, b) = if sub.len() >= 6 {
                    (*sub.get(3)?, *sub.get(4)?, *sub.get(5)?)
                } else {
                    (*sub.get(2)?, *sub.get(3)?, *sub.get(4)?)
                };
                Some(TerminalColor::Rgb(
                    u8::try_from(r.min(255)).unwrap_or(0),
                    u8::try_from(g.min(255)).unwrap_or(0),
                    u8::try_from(b.min(255)).unwrap_or(0),
                ))
            }
            _ => None,
        }
    }

    fn parse_extended_color<'a>(
        iter: &mut impl Iterator<Item = &'a [u16]>,
    ) -> Option<TerminalColor> {
        let mode = iter.next()?[0];
        match mode {
            5 => {
                let idx = iter.next()?[0];
                Some(TerminalColor::Indexed(
                    u8::try_from(idx.min(255)).unwrap_or(0),
                ))
            }
            2 => {
                let r = iter.next()?[0];
                let g = iter.next()?[0];
                let b = iter.next()?[0];
                Some(TerminalColor::Rgb(
                    u8::try_from(r.min(255)).unwrap_or(0),
                    u8::try_from(g.min(255)).unwrap_or(0),
                    u8::try_from(b.min(255)).unwrap_or(0),
                ))
            }
            _ => None,
        }
    }

    fn reset_sgr(&mut self) {
        self.current_fg = TerminalColor::Default;
        self.current_bg = TerminalColor::Default;
        self.current_attrs = CellAttributes::default();
    }

    fn erase_cell(&self) -> TerminalCell {
        TerminalCell {
            ch: ' ',
            fg: TerminalColor::Default,
            bg: self.current_bg,
            attrs: CellAttributes::default(),
        }
    }
    fn is_zero_width(c: char) -> bool {
        matches!(
            c as u32,
            0x0300..=0x036F // Combining Diacritical Marks
                | 0x1AB0..=0x1AFF // Combining Diacritical Marks Extended
                | 0x1DC0..=0x1DFF // Combining Diacritical Marks Supplement
                | 0x200B..=0x200F // Zero-width space, ZWNJ, ZWJ, LRM, RLM
                | 0x202A..=0x202E // Bidi embedding/override
                | 0x2060..=0x206F // Word joiner, invisible operators
                | 0x20D0..=0x20FF // Combining Diacritical Marks for Symbols
                | 0xFE00..=0xFE0F // Variation Selectors
                | 0xFE20..=0xFE2F // Combining Half Marks
                | 0xFEFF // Zero-width no-break space / BOM
                | 0xE0100..=0xE01EF // Variation Selectors Supplement
        )
    }
}

impl Perform for TerminalScreen {
    fn print(&mut self, c: char) {
        if Self::is_zero_width(c) {
            return;
        }
        self.last_printed_char = Some(c);
        if self.wrap_next {
            self.cursor_x = 0;
            self.line_feed();
        }
        let y = self.cursor_y.min(self.rows - 1);
        let x = self.cursor_x.min(self.cols - 1);
        self.lines[y].cells[x] = TerminalCell {
            ch: c,
            fg: self.current_fg,
            bg: self.current_bg,
            attrs: self.current_attrs,
        };
        if self.cursor_x + 1 < self.cols {
            self.cursor_x += 1;
            self.wrap_next = false;
        } else {
            self.wrap_next = true;
        }
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' | 0x0B | 0x0C => self.line_feed(),
            b'\r' => {
                self.cursor_x = 0;
                self.wrap_next = false;
            }
            b'\t' => {
                let next_tab = ((self.cursor_x / 8) + 1) * 8;
                self.cursor_x = next_tab.min(self.cols - 1);
                self.wrap_next = false;
            }
            0x08 => {
                self.cursor_x = self.cursor_x.saturating_sub(1);
                self.wrap_next = false;
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if params.len() >= 2
            && (params[0] == b"0" || params[0] == b"2")
            && let Ok(title) = std::str::from_utf8(params[1])
        {
            self.title = title.to_owned();
        }
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _ignore: bool, byte: u8) {
        if !intermediates.is_empty() {
            return;
        }
        match byte {
            b'7' => {
                self.saved_cursor = SavedCursor {
                    x: self.cursor_x,
                    y: self.cursor_y,
                    fg: self.current_fg,
                    bg: self.current_bg,
                    attrs: self.current_attrs,
                };
            }
            b'8' => {
                self.cursor_x = self.saved_cursor.x.min(self.cols - 1);
                self.cursor_y = self.saved_cursor.y.min(self.rows - 1);
                self.current_fg = self.saved_cursor.fg;
                self.current_bg = self.saved_cursor.bg;
                self.current_attrs = self.saved_cursor.attrs;
                self.wrap_next = false;
            }
            b'D' => self.line_feed(),
            b'E' => {
                self.cursor_x = 0;
                self.line_feed();
            }
            b'M' => self.reverse_index(),
            b'c' => {
                self.clear_all();
                self.reset_sgr();
                self.scroll_top = 0;
                self.scroll_bottom = self.rows - 1;
            }
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        let first = params
            .iter()
            .next()
            .and_then(|p| p.first().copied())
            .unwrap_or(0);
        let p1 = |default: usize| -> usize {
            let val = usize::from(first);
            if val == 0 { default } else { val }
        };
        let p2 = |default: usize| -> usize {
            let val = params
                .iter()
                .nth(1)
                .and_then(|p| p.first().copied())
                .map_or(0, usize::from);
            if val == 0 { default } else { val }
        };

        if intermediates == b"?$" && action == 'p' {
            let status: u8 = match first {
                1 => {
                    if self.application_cursor_keys {
                        1
                    } else {
                        2
                    }
                }
                9 => {
                    if matches!(self.mouse_tracking_mode, MouseTrackingMode::X10) {
                        1
                    } else {
                        2
                    }
                }
                25 => {
                    if self.cursor_visible {
                        1
                    } else {
                        2
                    }
                }
                47 | 1047 | 1049 => {
                    if self.is_alternate_buffer {
                        1
                    } else {
                        2
                    }
                }
                1000 => {
                    if matches!(self.mouse_tracking_mode, MouseTrackingMode::Normal) {
                        1
                    } else {
                        2
                    }
                }
                1002 => {
                    if matches!(self.mouse_tracking_mode, MouseTrackingMode::ButtonEvent) {
                        1
                    } else {
                        2
                    }
                }
                1003 => {
                    if matches!(self.mouse_tracking_mode, MouseTrackingMode::AnyEvent) {
                        1
                    } else {
                        2
                    }
                }
                1006 => {
                    if matches!(self.mouse_format, MouseFormat::Sgr) {
                        1
                    } else {
                        2
                    }
                }
                2004 => {
                    if self.bracketed_paste {
                        1
                    } else {
                        2
                    }
                }
                2026 => {
                    if self.synchronized_output {
                        1
                    } else {
                        2
                    }
                }
                _ => 0,
            };
            self.pending_responses
                .push(format!("\x1b[?{first};{status}$y").into_bytes());
            return;
        }

        if intermediates == b"?" {
            let set = action == 'h';
            if action == 'h' || action == 'l' {
                for param in params.iter() {
                    match param[0] {
                        1 => self.application_cursor_keys = set,
                        9 => {
                            self.mouse_tracking_mode = if set {
                                MouseTrackingMode::X10
                            } else {
                                MouseTrackingMode::None
                            };
                        }
                        25 => self.cursor_visible = set,
                        47 | 1047 | 1049 => {
                            if set {
                                self.enter_alternate_buffer();
                            } else {
                                self.leave_alternate_buffer();
                            }
                        }
                        1000 => {
                            self.mouse_tracking_mode = if set {
                                MouseTrackingMode::Normal
                            } else {
                                MouseTrackingMode::None
                            };
                        }
                        1002 => {
                            self.mouse_tracking_mode = if set {
                                MouseTrackingMode::ButtonEvent
                            } else {
                                MouseTrackingMode::None
                            };
                        }
                        1003 => {
                            self.mouse_tracking_mode = if set {
                                MouseTrackingMode::AnyEvent
                            } else {
                                MouseTrackingMode::None
                            };
                        }
                        1006 => {
                            self.mouse_format = if set {
                                MouseFormat::Sgr
                            } else {
                                MouseFormat::X10
                            };
                        }
                        2004 => self.bracketed_paste = set,
                        2026 => self.synchronized_output = set,
                        _ => {}
                    }
                }
            }
            return;
        }

        if !intermediates.is_empty() {
            return;
        }

        match action {
            'A' => {
                self.cursor_y = self.cursor_y.saturating_sub(p1(1));
                self.wrap_next = false;
            }
            'B' => {
                self.cursor_y = (self.cursor_y + p1(1)).min(self.rows - 1);
                self.wrap_next = false;
            }
            'C' => {
                self.cursor_x = (self.cursor_x + p1(1)).min(self.cols - 1);
                self.wrap_next = false;
            }
            'D' => {
                self.cursor_x = self.cursor_x.saturating_sub(p1(1));
                self.wrap_next = false;
            }
            'E' => {
                self.cursor_y = (self.cursor_y + p1(1)).min(self.rows - 1);
                self.cursor_x = 0;
                self.wrap_next = false;
            }
            'F' => {
                self.cursor_y = self.cursor_y.saturating_sub(p1(1));
                self.cursor_x = 0;
                self.wrap_next = false;
            }
            'G' | '`' => {
                self.cursor_x = (p1(1) - 1).min(self.cols - 1);
                self.wrap_next = false;
            }
            'H' | 'f' => {
                let row = (p1(1) - 1).min(self.rows - 1);
                let col = (p2(1) - 1).min(self.cols - 1);
                self.cursor_y = row;
                self.cursor_x = col;
                self.wrap_next = false;
            }
            'd' => {
                self.cursor_y = (p1(1) - 1).min(self.rows - 1);
                self.wrap_next = false;
            }
            'b' => {
                if let Some(ch) = self.last_printed_char {
                    let count = p1(1).min(self.cols * self.rows);
                    for _ in 0..count {
                        self.print(ch);
                    }
                }
            }
            'J' => {
                let blank = self.erase_cell();
                match first {
                    0 => {
                        let y = self.cursor_y;
                        let x = self.cursor_x;
                        for cell in &mut self.lines[y].cells[x..] {
                            *cell = blank;
                        }
                        for row in (y + 1)..self.rows {
                            self.lines[row].clear_with(blank);
                        }
                    }
                    1 => {
                        let y = self.cursor_y;
                        let x = self.cursor_x.min(self.cols - 1);
                        for line in self.lines.iter_mut().take(y) {
                            line.clear_with(blank);
                        }
                        for cell in &mut self.lines[y].cells[..=x] {
                            *cell = blank;
                        }
                    }
                    2 | 3 => {
                        for line in &mut self.lines {
                            line.clear_with(blank);
                        }
                        if first == 3 && !self.is_alternate_buffer {
                            self.scrollback.clear();
                        }
                    }
                    _ => {}
                }
            }
            'K' => {
                let blank = self.erase_cell();
                let y = self.cursor_y;
                let x = self.cursor_x.min(self.cols - 1);
                match first {
                    0 => {
                        for cell in &mut self.lines[y].cells[x..] {
                            *cell = blank;
                        }
                    }
                    1 => {
                        for cell in &mut self.lines[y].cells[..=x] {
                            *cell = blank;
                        }
                    }
                    2 => self.lines[y].clear_with(blank),
                    _ => {}
                }
            }
            'L' => {
                let count = p1(1).min(self.rows - self.cursor_y);
                let bottom = self.scroll_bottom.min(self.rows - 1);
                if self.cursor_y <= bottom {
                    let blank = self.erase_cell();
                    for _ in 0..count {
                        self.lines.remove(bottom);
                        self.lines
                            .insert(self.cursor_y, TerminalLine::new_with(self.cols, blank));
                    }
                }
            }
            'M' => {
                let count = p1(1).min(self.rows - self.cursor_y);
                let bottom = self.scroll_bottom.min(self.rows - 1);
                if self.cursor_y <= bottom {
                    let blank = self.erase_cell();
                    for _ in 0..count {
                        self.lines.remove(self.cursor_y);
                        self.lines
                            .insert(bottom, TerminalLine::new_with(self.cols, blank));
                    }
                }
            }
            'P' => {
                let blank = self.erase_cell();
                let count = p1(1).min(self.cols - self.cursor_x);
                let row = &mut self.lines[self.cursor_y].cells;
                row.drain(self.cursor_x..(self.cursor_x + count));
                row.resize(self.cols, blank);
            }
            '@' => {
                let blank = self.erase_cell();
                let count = p1(1).min(self.cols - self.cursor_x);
                let row = &mut self.lines[self.cursor_y].cells;
                for _ in 0..count {
                    row.insert(self.cursor_x, blank);
                }
                row.truncate(self.cols);
            }
            'X' => {
                let blank = self.erase_cell();
                let count = p1(1).min(self.cols - self.cursor_x);
                for cell in
                    &mut self.lines[self.cursor_y].cells[self.cursor_x..self.cursor_x + count]
                {
                    *cell = blank;
                }
            }
            'S' => self.scroll_up_region(p1(1)),
            'T' => self.scroll_down_region(p1(1)),
            'r' => {
                let top = (p1(1) - 1).min(self.rows - 1);
                let bottom = (p2(self.rows) - 1).min(self.rows - 1);
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                } else {
                    self.scroll_top = 0;
                    self.scroll_bottom = self.rows - 1;
                }
                self.cursor_x = 0;
                self.cursor_y = 0;
                self.wrap_next = false;
            }
            'm' => self.apply_sgr(params),
            's' => {
                self.saved_cursor = SavedCursor {
                    x: self.cursor_x,
                    y: self.cursor_y,
                    fg: self.current_fg,
                    bg: self.current_bg,
                    attrs: self.current_attrs,
                };
            }
            'u' => {
                self.cursor_x = self.saved_cursor.x.min(self.cols - 1);
                self.cursor_y = self.saved_cursor.y.min(self.rows - 1);
                self.wrap_next = false;
            }
            'n' => match first {
                5 => self.pending_responses.push(b"\x1b[0n".to_vec()),
                6 => self.pending_responses.push(
                    format!("\x1b[{};{}R", self.cursor_y + 1, self.cursor_x + 1).into_bytes(),
                ),
                _ => {}
            },
            'c' if first == 0 => {
                self.pending_responses.push(b"\x1b[?62;22c".to_vec());
            }
            _ => {}
        }
    }
}
