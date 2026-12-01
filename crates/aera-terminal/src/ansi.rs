//! Incremental ANSI escape parser for `MultiBuffer` command block output.

use std::collections::VecDeque;
use std::ops::Range;

use vte::{Params, Perform};

use crate::color::{CellAttributes, TerminalColor, apply_sgr_params};

/// A styled run of text within a terminal block line, indexed as UTF-8 `u32` byte offsets in [`BlockLine::raw_text`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StyledSpan {
    pub start: u32,
    pub end: u32,
    pub fg: TerminalColor,
    pub bg: TerminalColor,
    pub attrs: CellAttributes,
}

impl StyledSpan {
    #[inline]
    pub fn new(
        range: Range<usize>,
        fg: TerminalColor,
        bg: TerminalColor,
        attrs: CellAttributes,
    ) -> Self {
        Self {
            start: u32::try_from(range.start).unwrap_or(u32::MAX),
            end: u32::try_from(range.end).unwrap_or(u32::MAX),
            fg,
            bg,
            attrs: attrs.with_block_span_flags(),
        }
    }

    #[inline]
    pub fn plain(range: Range<usize>) -> Self {
        Self::new(
            range,
            TerminalColor::Default,
            TerminalColor::Default,
            CellAttributes::EMPTY,
        )
    }

    #[inline]
    pub fn range(&self) -> Range<usize> {
        self.start as usize..self.end as usize
    }

    #[inline]
    pub fn len(&self) -> usize {
        (self.end as usize).saturating_sub(self.start as usize)
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.start >= self.end
    }

    #[inline]
    pub const fn bold(&self) -> bool {
        self.attrs.bold()
    }

    #[inline]
    pub const fn italic(&self) -> bool {
        self.attrs.italic()
    }

    #[inline]
    pub const fn underline(&self) -> bool {
        self.attrs.underline()
    }
}

/// A single line of output inside a [`crate::block_session::TerminalBlock`].
///
/// An empty `spans` slice denotes a single unstyled plain span across the entire `raw_text`,
/// avoiding per-line heap allocations for plain output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlockLine {
    pub raw_text: String,
    pub spans: Box<[StyledSpan]>,
}

impl BlockLine {
    pub fn from_plain(text: impl Into<String>) -> Self {
        Self {
            raw_text: text.into(),
            spans: Box::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct StyleState {
    fg: TerminalColor,
    bg: TerminalColor,
    attrs: CellAttributes,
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
        if self.state.current_row.capacity() > 4096 {
            self.state.current_row.shrink_to(1024);
        }
        self.state.cursor_x = 0;
        self.state.style = StyleState::default();
        self.last_sync_had_trailing = false;
    }

    /// Incrementally drains newly completed lines into `target` and updates the trailing
    /// in-progress line in `O(delta)` without cloning previously committed lines.
    #[cfg(test)]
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

    /// Incrementally drains newly completed lines into `target` while capping total lines in `O(delta)`.
    pub fn sync_into_bounded(&mut self, target: &mut VecDeque<BlockLine>, max_lines: usize) {
        if self.last_sync_had_trailing {
            target.pop_back();
        }
        for line in self.state.completed_lines.drain(..) {
            if max_lines > 0 && target.len() >= max_lines {
                target.pop_front();
            }
            target.push_back(line);
        }
        if self.state.current_row.is_empty() {
            self.last_sync_had_trailing = false;
        } else {
            if max_lines > 0 && target.len() >= max_lines {
                target.pop_front();
            }
            target.push_back(ParserState::build_line(&self.state.current_row));
            self.last_sync_had_trailing = true;
        }
    }

    /// Returns all completed lines plus the current in-progress line if non-empty.
    #[cfg(test)]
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
            let span_attrs = sc.style.attrs.with_block_span_flags();
            let is_plain_char = sc.style.fg == TerminalColor::Default
                && sc.style.bg == TerminalColor::Default
                && !span_attrs.has_block_span_style();
            if spans.is_empty() && is_plain_char {
                continue;
            }
            if spans.is_empty() && byte_start > 0 {
                spans.push(StyledSpan::plain(0..byte_start));
            }
            if let Some(last) = spans.last_mut()
                && last.fg == sc.style.fg
                && last.bg == sc.style.bg
                && last.attrs == span_attrs
            {
                last.end = u32::try_from(byte_end).unwrap_or(u32::MAX);
            } else {
                spans.push(StyledSpan::new(
                    byte_start..byte_end,
                    sc.style.fg,
                    sc.style.bg,
                    span_attrs,
                ));
            }
        }
        BlockLine {
            raw_text,
            spans: spans.into_boxed_slice(),
        }
    }

    fn finish_line(&mut self) {
        let line = Self::build_line(&self.current_row);
        self.completed_lines.push(line);
        self.current_row.clear();
        self.cursor_x = 0;
    }

    fn apply_sgr(&mut self, params: &Params) {
        apply_sgr_params(
            &mut self.style.fg,
            &mut self.style.bg,
            &mut self.style.attrs,
            params,
        );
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
