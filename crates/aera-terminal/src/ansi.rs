//! Incremental ANSI escape parser for `MultiBuffer` command block output.

use std::ops::Range;

use vte::{Params, Perform};

use crate::color::TerminalColor;

/// A styled run of text within a terminal block line, indexed as a UTF-8 byte range in [`BlockLine::raw_text`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledSpan {
    pub range: Range<usize>,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

impl StyledSpan {
    pub fn plain(range: Range<usize>) -> Self {
        Self {
            range,
            fg: TerminalColor::Default,
            bg: TerminalColor::Default,
            bold: false,
            italic: false,
            underline: false,
        }
    }
}

/// A single line of output inside a [`crate::block_session::TerminalBlock`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockLine {
    pub raw_text: String,
    pub spans: Vec<StyledSpan>,
}

impl BlockLine {
    pub fn from_plain(text: impl Into<String>) -> Self {
        let raw = text.into();
        let spans = if raw.is_empty() {
            Vec::new()
        } else {
            vec![StyledSpan::plain(0..raw.len())]
        };
        Self {
            raw_text: raw,
            spans,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StyleState {
    fg: TerminalColor,
    bg: TerminalColor,
    bold: bool,
    italic: bool,
    underline: bool,
}

#[derive(Clone, Debug)]
struct StyledChar {
    ch: char,
    style: StyleState,
}

/// Incremental parser that converts ANSI byte streams into [`BlockLine`]s.
pub struct AnsiOutputParser {
    parser: vte::Parser,
    state: ParserState,
    last_sync_had_trailing: bool,
}

impl std::fmt::Debug for AnsiOutputParser {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AnsiOutputParser")
            .field("lines", &self.state.completed_lines.len())
            .finish_non_exhaustive()
    }
}

struct ParserState {
    completed_lines: Vec<BlockLine>,
    current_row: Vec<StyledChar>,
    cursor_x: usize,
    style: StyleState,
}

impl Default for AnsiOutputParser {
    fn default() -> Self {
        Self::new()
    }
}

impl AnsiOutputParser {
    pub fn new() -> Self {
        Self {
            parser: vte::Parser::new(),
            state: ParserState {
                completed_lines: Vec::new(),
                current_row: Vec::new(),
                cursor_x: 0,
                style: StyleState::default(),
            },
            last_sync_had_trailing: false,
        }
    }

    pub fn push_str(&mut self, text: &str) {
        self.parser.advance(&mut self.state, text.as_bytes());
    }

    pub fn reset(&mut self) {
        self.state.completed_lines.clear();
        self.state.current_row.clear();
        self.state.cursor_x = 0;
        self.state.style = StyleState::default();
        self.last_sync_had_trailing = false;
    }

    /// Incrementally drains newly completed lines into `target` and updates the trailing
    /// in-progress line in `O(delta)` without cloning previously committed lines.
    pub fn sync_into(&mut self, target: &mut Vec<BlockLine>) {
        if self.last_sync_had_trailing {
            target.pop();
        }
        target.append(&mut self.state.completed_lines);
        if self.state.current_row.is_empty() {
            self.last_sync_had_trailing = false;
        } else {
            target.push(ParserState::build_line(&self.state.current_row));
            self.last_sync_had_trailing = true;
        }
    }

    /// Returns all completed lines plus the current in-progress line if non-empty.
    pub fn snapshot_lines(&self) -> Vec<BlockLine> {
        let mut out = self.state.completed_lines.clone();
        if !self.state.current_row.is_empty() {
            out.push(ParserState::build_line(&self.state.current_row));
        }
        out
    }
}

impl ParserState {
    fn build_line(chars: &[StyledChar]) -> BlockLine {
        let mut raw_text = String::with_capacity(chars.len());
        let mut spans: Vec<StyledSpan> = Vec::new();
        for sc in chars {
            let byte_start = raw_text.len();
            raw_text.push(sc.ch);
            let byte_end = raw_text.len();
            if let Some(last) = spans.last_mut()
                && last.fg == sc.style.fg
                && last.bg == sc.style.bg
                && last.bold == sc.style.bold
                && last.italic == sc.style.italic
                && last.underline == sc.style.underline
            {
                last.range.end = byte_end;
            } else {
                spans.push(StyledSpan {
                    range: byte_start..byte_end,
                    fg: sc.style.fg,
                    bg: sc.style.bg,
                    bold: sc.style.bold,
                    italic: sc.style.italic,
                    underline: sc.style.underline,
                });
            }
        }
        BlockLine { raw_text, spans }
    }

    fn finish_line(&mut self) {
        let line = Self::build_line(&self.current_row);
        self.completed_lines.push(line);
        self.current_row.clear();
        self.cursor_x = 0;
    }

    fn apply_sgr(&mut self, params: &Params) {
        if params.is_empty() {
            self.style = StyleState::default();
            return;
        }
        let mut iter = params.iter();
        while let Some(param) = iter.next() {
            let code = param[0];
            match code {
                0 => self.style = StyleState::default(),
                1 => self.style.bold = true,
                3 => self.style.italic = true,
                4 => self.style.underline = true,
                22 => self.style.bold = false,
                23 => self.style.italic = false,
                24 => self.style.underline = false,
                30..=37 => {
                    self.style.fg = TerminalColor::Indexed(u8::try_from(code - 30).unwrap_or(7));
                }
                38 => {
                    if let Some(c) = Self::parse_ext(&mut iter) {
                        self.style.fg = c;
                    }
                }
                39 => self.style.fg = TerminalColor::Default,
                40..=47 => {
                    self.style.bg = TerminalColor::Indexed(u8::try_from(code - 40).unwrap_or(0));
                }
                48 => {
                    if let Some(c) = Self::parse_ext(&mut iter) {
                        self.style.bg = c;
                    }
                }
                49 => self.style.bg = TerminalColor::Default,
                90..=97 => {
                    self.style.fg =
                        TerminalColor::Indexed(u8::try_from(code - 90 + 8).unwrap_or(15));
                }
                100..=107 => {
                    self.style.bg =
                        TerminalColor::Indexed(u8::try_from(code - 100 + 8).unwrap_or(8));
                }
                _ => {}
            }
        }
    }

    fn parse_ext<'a>(iter: &mut impl Iterator<Item = &'a [u16]>) -> Option<TerminalColor> {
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
}

impl Perform for ParserState {
    fn print(&mut self, c: char) {
        let sc = StyledChar {
            ch: c,
            style: self.style,
        };
        if self.cursor_x < self.current_row.len() {
            self.current_row[self.cursor_x] = sc;
        } else {
            while self.current_row.len() < self.cursor_x {
                self.current_row.push(StyledChar {
                    ch: ' ',
                    style: StyleState::default(),
                });
            }
            self.current_row.push(sc);
        }
        self.cursor_x += 1;
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' => self.finish_line(),
            b'\r' => self.cursor_x = 0,
            b'\t' => {
                let next = ((self.cursor_x / 8) + 1) * 8;
                while self.cursor_x < next {
                    self.print(' ');
                }
            }
            0x08 => {
                self.cursor_x = self.cursor_x.saturating_sub(1);
            }
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], _ignore: bool, action: char) {
        if !intermediates.is_empty() {
            return;
        }
        match action {
            'm' => self.apply_sgr(params),
            'K' => {
                let code = params
                    .iter()
                    .next()
                    .and_then(|p| p.first().copied())
                    .unwrap_or(0);
                match code {
                    0 => self.current_row.truncate(self.cursor_x),
                    2 => {
                        self.current_row.clear();
                        self.cursor_x = 0;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
}
