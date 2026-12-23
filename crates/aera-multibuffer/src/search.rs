use crate::view::{
    clamp_char_boundary, next_char_boundary, next_word_boundary, prev_char_boundary,
    prev_word_boundary,
};
use gpui::{Bounds, Keystroke, Pixels, ShapedLine, px};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

const MAX_SEARCH_UNDO: usize = 64;

/// A single match range in display coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchMatch {
    pub row: usize,
    pub start_col: usize,
    pub end_col: usize,
}

/// Non-empty search results paired with the active match index.
#[derive(Clone, Debug)]
pub struct SearchResults {
    pub matches: Arc<[SearchMatch]>,
    pub current: Option<usize>,
}

/// State of the in-view `⌘F` search bar and its active matches.
#[derive(Debug)]
pub struct SearchState {
    pub open: bool,
    pub show_bar: bool,
    pub query: String,
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub is_selecting: bool,
    pub input_bounds: Rc<Cell<Bounds<Pixels>>>,
    pub shaped: Rc<RefCell<Option<ShapedLine>>>,
    pub undo: VecDeque<(String, usize)>,
    pub redo: Vec<(String, usize)>,
    pub results: Option<SearchResults>,
}

impl Default for SearchState {
    fn default() -> Self {
        Self {
            open: false,
            show_bar: false,
            query: String::new(),
            cursor: 0,
            anchor: None,
            is_selecting: false,
            input_bounds: Rc::new(Cell::new(Bounds::default())),
            shaped: Rc::new(RefCell::new(None)),
            undo: VecDeque::new(),
            redo: Vec::new(),
            results: None,
        }
    }
}

impl SearchState {
    pub fn selection_range(&self) -> Option<Range<usize>> {
        let a = self.anchor?;
        if a == self.cursor {
            None
        } else {
            Some(a.min(self.cursor)..a.max(self.cursor))
        }
    }

    pub fn push_undo(&mut self) {
        self.redo.clear();
        self.undo.push_back((self.query.clone(), self.cursor));
        if self.undo.len() > MAX_SEARCH_UNDO {
            self.undo.pop_front();
        }
    }

    pub fn replace_selection_or_insert(&mut self, insert: &str) {
        self.push_undo();
        if let Some(r) = self.selection_range() {
            self.query.replace_range(r.clone(), insert);
            self.cursor = r.start + insert.len();
        } else {
            self.query.insert_str(self.cursor, insert);
            self.cursor += insert.len();
        }
        self.anchor = None;
    }

    pub fn move_cursor(&mut self, next: usize, extend: bool) {
        let clamped = clamp_char_boundary(&self.query, next);
        if extend {
            if self.anchor.is_none() {
                self.anchor = Some(self.cursor);
            }
        } else {
            self.anchor = None;
        }
        self.cursor = clamped;
    }

    pub fn apply_history(&mut self, redo: bool) -> bool {
        let entry = if redo {
            self.redo.pop()
        } else {
            self.undo.pop_back()
        };
        let Some((query, cursor)) = entry else {
            return false;
        };
        let current = (self.query.clone(), self.cursor);
        if redo {
            self.undo.push_back(current);
        } else {
            self.redo.push(current);
        }
        self.query = query;
        self.cursor = cursor.min(self.query.len());
        self.anchor = None;
        true
    }

    pub(crate) fn backspace(&mut self, unit: SearchMoveUnit) -> bool {
        if self.selection_range().is_some() {
            self.replace_selection_or_insert("");
            return true;
        }
        if self.cursor == 0 {
            return false;
        }
        let start = match unit {
            SearchMoveUnit::Line => 0,
            SearchMoveUnit::Word => prev_word_boundary(&self.query, self.cursor),
            SearchMoveUnit::Char => prev_char_boundary(&self.query, self.cursor),
        };
        self.push_undo();
        self.query.replace_range(start..self.cursor, "");
        self.cursor = start;
        true
    }

    pub(crate) fn delete_forward(&mut self, unit: SearchMoveUnit) -> bool {
        if self.selection_range().is_some() {
            self.replace_selection_or_insert("");
            return true;
        }
        if self.cursor >= self.query.len() {
            return false;
        }
        let end = match unit {
            SearchMoveUnit::Line => self.query.len(),
            SearchMoveUnit::Word => next_word_boundary(&self.query, self.cursor),
            SearchMoveUnit::Char => next_char_boundary(&self.query, self.cursor),
        };
        self.push_undo();
        self.query.replace_range(self.cursor..end, "");
        true
    }

    pub fn col_for_x(&self, x: Pixels) -> usize {
        if self.query.is_empty() {
            return 0;
        }
        let bounds = self.input_bounds.get();
        let rel_x = (x - bounds.origin.x).max(px(0.0));
        let col = self
            .shaped
            .borrow()
            .as_ref()
            .map_or(self.query.len(), |s| s.closest_index_for_x(rel_x));
        clamp_char_boundary(&self.query, col.min(self.query.len()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SearchMoveUnit {
    Char,
    Word,
    Line,
}

pub(crate) enum SearchCommand<'a> {
    Close,
    Step {
        forward: bool,
    },
    Move {
        forward: bool,
        unit: SearchMoveUnit,
        extend: bool,
    },
    SelectAll,
    Copy,
    Cut,
    Paste,
    Undo,
    Redo,
    Consume,
    Backspace(SearchMoveUnit),
    Delete(SearchMoveUnit),
    Insert(&'a str),
}

pub(crate) fn parse_search_command(ks: &Keystroke) -> Option<SearchCommand<'_>> {
    if aera_ui::is_primary_modifier(&ks.modifiers) {
        return match ks.key.as_str() {
            "f" => Some(SearchCommand::Consume),
            "a" => Some(SearchCommand::SelectAll),
            "c" => Some(SearchCommand::Copy),
            "x" => Some(SearchCommand::Cut),
            "v" => Some(SearchCommand::Paste),
            "z" => Some(if ks.modifiers.shift {
                SearchCommand::Redo
            } else {
                SearchCommand::Undo
            }),
            #[cfg(not(target_os = "macos"))]
            "y" => Some(SearchCommand::Redo),
            #[cfg(target_os = "macos")]
            "left" => Some(SearchCommand::Move {
                forward: false,
                unit: SearchMoveUnit::Line,
                extend: ks.modifiers.shift,
            }),
            #[cfg(target_os = "macos")]
            "right" => Some(SearchCommand::Move {
                forward: true,
                unit: SearchMoveUnit::Line,
                extend: ks.modifiers.shift,
            }),
            #[cfg(target_os = "macos")]
            "up" => Some(SearchCommand::Move {
                forward: false,
                unit: SearchMoveUnit::Line,
                extend: ks.modifiers.shift,
            }),
            #[cfg(target_os = "macos")]
            "down" => Some(SearchCommand::Move {
                forward: true,
                unit: SearchMoveUnit::Line,
                extend: ks.modifiers.shift,
            }),
            #[cfg(target_os = "macos")]
            "backspace" => Some(SearchCommand::Backspace(SearchMoveUnit::Line)),
            #[cfg(target_os = "macos")]
            "delete" => Some(SearchCommand::Delete(SearchMoveUnit::Line)),
            #[cfg(not(target_os = "macos"))]
            "left" => Some(SearchCommand::Move {
                forward: false,
                unit: SearchMoveUnit::Word,
                extend: ks.modifiers.shift,
            }),
            #[cfg(not(target_os = "macos"))]
            "right" => Some(SearchCommand::Move {
                forward: true,
                unit: SearchMoveUnit::Word,
                extend: ks.modifiers.shift,
            }),
            #[cfg(not(target_os = "macos"))]
            "backspace" => Some(SearchCommand::Backspace(SearchMoveUnit::Word)),
            #[cfg(not(target_os = "macos"))]
            "delete" => Some(SearchCommand::Delete(SearchMoveUnit::Word)),
            _ => None,
        };
    }

    #[cfg(target_os = "macos")]
    if ks.modifiers.control && !ks.modifiers.platform && !ks.modifiers.alt {
        return match ks.key.as_str() {
            "a" => Some(SearchCommand::Move {
                forward: false,
                unit: SearchMoveUnit::Line,
                extend: ks.modifiers.shift,
            }),
            "e" => Some(SearchCommand::Move {
                forward: true,
                unit: SearchMoveUnit::Line,
                extend: ks.modifiers.shift,
            }),
            "k" => Some(SearchCommand::Delete(SearchMoveUnit::Line)),
            "u" => Some(SearchCommand::Backspace(SearchMoveUnit::Line)),
            "w" => Some(SearchCommand::Backspace(SearchMoveUnit::Word)),
            "d" => Some(SearchCommand::Delete(SearchMoveUnit::Char)),
            "h" => Some(SearchCommand::Backspace(SearchMoveUnit::Char)),
            "b" => Some(SearchCommand::Move {
                forward: false,
                unit: SearchMoveUnit::Char,
                extend: ks.modifiers.shift,
            }),
            "f" => Some(SearchCommand::Move {
                forward: true,
                unit: SearchMoveUnit::Char,
                extend: ks.modifiers.shift,
            }),
            "p" => Some(SearchCommand::Step { forward: false }),
            "n" => Some(SearchCommand::Step { forward: true }),
            _ => None,
        };
    }

    let unit = if aera_ui::is_word_modifier(&ks.modifiers) {
        SearchMoveUnit::Word
    } else {
        SearchMoveUnit::Char
    };

    match ks.key.as_str() {
        "escape" => Some(SearchCommand::Close),
        "enter" => Some(SearchCommand::Step {
            forward: !ks.modifiers.shift,
        }),
        "up" => Some(SearchCommand::Step { forward: false }),
        "down" => Some(SearchCommand::Step { forward: true }),
        "left" => Some(SearchCommand::Move {
            forward: false,
            unit,
            extend: ks.modifiers.shift,
        }),
        "right" => Some(SearchCommand::Move {
            forward: true,
            unit,
            extend: ks.modifiers.shift,
        }),
        "home" => Some(SearchCommand::Move {
            forward: false,
            unit: SearchMoveUnit::Line,
            extend: ks.modifiers.shift,
        }),
        "end" => Some(SearchCommand::Move {
            forward: true,
            unit: SearchMoveUnit::Line,
            extend: ks.modifiers.shift,
        }),
        "backspace" => Some(SearchCommand::Backspace(unit)),
        "delete" => Some(SearchCommand::Delete(unit)),
        _ if !ks.modifiers.control => ks
            .key_char
            .as_deref()
            .filter(|ch| !ch.chars().all(char::is_control))
            .map(SearchCommand::Insert),
        _ => None,
    }
}

pub(crate) fn find_case_insensitive_ascii_or_utf8(
    text: &str,
    query_lower: &str,
    q_chars: &[char],
    row: usize,
    out: &mut Vec<SearchMatch>,
) {
    aera_text::find_case_insensitive_ranges(text, query_lower, q_chars, |range| {
        out.push(SearchMatch {
            row,
            start_col: range.start,
            end_col: range.end,
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_search_case_insensitive_ascii_and_utf8() {
        let mut out = Vec::new();
        find_case_insensitive_ascii_or_utf8("let x = Let(LET);", "let", &[], 3, &mut out);
        assert_eq!(
            out,
            vec![
                SearchMatch {
                    row: 3,
                    start_col: 0,
                    end_col: 3
                },
                SearchMatch {
                    row: 3,
                    start_col: 8,
                    end_col: 11
                },
                SearchMatch {
                    row: 3,
                    start_col: 12,
                    end_col: 15
                },
            ]
        );

        out.clear();
        let q_chars: Vec<char> = "привет".chars().collect();
        find_case_insensitive_ascii_or_utf8("Привет мир ПРИВЕТ", "привет", &q_chars, 7, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(
            &"Привет мир ПРИВЕТ"[out[0].start_col..out[0].end_col],
            "Привет"
        );
        assert_eq!(
            &"Привет мир ПРИВЕТ"[out[1].start_col..out[1].end_col],
            "ПРИВЕТ"
        );

        out.clear();
        find_case_insensitive_ascii_or_utf8("aaa", "aa", &[], 0, &mut out);
        assert_eq!(
            out,
            vec![SearchMatch {
                row: 0,
                start_col: 0,
                end_col: 2
            }]
        );
    }

    #[test]
    fn test_search_state_editing_and_history() {
        let mut s = SearchState::default();
        assert!(!s.backspace(SearchMoveUnit::Char));
        assert!(!s.delete_forward(SearchMoveUnit::Char));

        s.replace_selection_or_insert("hello world");
        assert_eq!(s.query, "hello world");
        assert_eq!(s.cursor, 11);

        assert!(s.backspace(SearchMoveUnit::Word));
        assert_eq!(s.query, "hello ");
        assert_eq!(s.cursor, 6);

        assert!(s.apply_history(false));
        assert_eq!(s.query, "hello world");
        assert!(s.apply_history(true));
        assert_eq!(s.query, "hello ");

        s.move_cursor(0, false);
        assert!(s.delete_forward(SearchMoveUnit::Char));
        assert_eq!(s.query, "ello ");
        assert!(s.delete_forward(SearchMoveUnit::Word));
        assert_eq!(s.query, " ");
        s.replace_selection_or_insert("one two");
        s.move_cursor(0, false);
        assert!(s.delete_forward(SearchMoveUnit::Line));
        assert_eq!(s.query, "");

        #[cfg(target_os = "macos")]
        {
            let alt_del = Keystroke::parse("alt-delete").expect("alt-delete");
            assert!(matches!(
                parse_search_command(&alt_del),
                Some(SearchCommand::Delete(SearchMoveUnit::Word))
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("cmd-delete").expect("cmd-delete")),
                Some(SearchCommand::Delete(SearchMoveUnit::Line))
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("cmd-up").expect("cmd-up")),
                Some(SearchCommand::Move {
                    forward: false,
                    unit: SearchMoveUnit::Line,
                    extend: false
                })
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("cmd-down").expect("cmd-down")),
                Some(SearchCommand::Move {
                    forward: true,
                    unit: SearchMoveUnit::Line,
                    extend: false
                })
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("ctrl-a").expect("ctrl-a")),
                Some(SearchCommand::Move {
                    forward: false,
                    unit: SearchMoveUnit::Line,
                    extend: false
                })
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("ctrl-e").expect("ctrl-e")),
                Some(SearchCommand::Move {
                    forward: true,
                    unit: SearchMoveUnit::Line,
                    extend: false
                })
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("ctrl-k").expect("ctrl-k")),
                Some(SearchCommand::Delete(SearchMoveUnit::Line))
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("ctrl-u").expect("ctrl-u")),
                Some(SearchCommand::Backspace(SearchMoveUnit::Line))
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("ctrl-w").expect("ctrl-w")),
                Some(SearchCommand::Backspace(SearchMoveUnit::Word))
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("ctrl-p").expect("ctrl-p")),
                Some(SearchCommand::Step { forward: false })
            ));
            assert!(matches!(
                parse_search_command(&Keystroke::parse("ctrl-n").expect("ctrl-n")),
                Some(SearchCommand::Step { forward: true })
            ));
        }

        #[cfg(not(target_os = "macos"))]
        assert!(matches!(
            parse_search_command(&Keystroke::parse("ctrl-delete").expect("ctrl-delete")),
            Some(SearchCommand::Delete(SearchMoveUnit::Word))
        ));
    }
}
