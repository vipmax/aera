//! MultiBuffer block terminal view and floating command input bar.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Element, Entity,
    FocusHandle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    InteractiveElement, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollDelta, ScrollEvent,
    ShapedLine, SharedString, StatefulInteractiveElement as _, Styled, Svg, TextAlign, TextRun,
    Window, div, fill, font, point, prelude::FluentBuilder as _, px, size, svg,
};

const ICON_CHEVRON_RIGHT: &[u8] = include_bytes!("../../../assets/icons/chevron_right.svg");
const ICON_FOLDER: &[u8] = include_bytes!("../../../assets/icons/folder.svg");

fn icon_svg(bytes: &'static [u8], size: f32, color: gpui::Rgba) -> Svg {
    svg()
        .data(bytes)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

use crate::block_element::{
    TerminalBlocksElement, TerminalInlineQuoteSlot, TerminalQuoteSelection, TerminalScrollState,
    clamp_char_boundary, word_range_at,
};
use crate::block_session::{BlockTerminalSession, folder_display_name};
use crate::clamp_finite_f32;
use crate::color::TerminalTheme;
use crate::completion::{CompletionItem, complete};

/// Which nested submenu is currently open in the folder menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderSubmenu {
    Enclosing,
    Subfolders,
}

/// Action triggered from the folder badge popover menu.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FolderMenuAction {
    ToggleMenu,
    CloseMenu,
    ChooseFolder,
    RevealInFinder,
    CopyPath,
    GoToParent,
    GoToHome,
    OpenSubmenu(Option<FolderSubmenu>),
    SelectFolder(PathBuf),
}

/// Action triggered from the terminal output search bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SearchAction {
    Prev,
    Next,
    Close,
    FocusSearch,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum InputSelectionMode {
    #[default]
    Char,
    Word {
        base_start: usize,
        base_end: usize,
    },
    Line {
        base_start: usize,
        base_end: usize,
    },
}

/// Snapshot of the command input buffer for undo/redo.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InputSnapshot {
    pub text: String,
    pub cursor_pos: usize,
    pub selection_anchor: Option<usize>,
}

/// State for the MultiBuffer block terminal and its floating input bar.
#[derive(Debug, Default)]
pub struct BlockViewState {
    pub scroll_state: TerminalScrollState,
    pub input_text: String,
    pub cursor_pos: usize,
    pub selection_anchor: Option<usize>,
    pub input_selection_mode: InputSelectionMode,
    pub is_selecting_input: bool,
    pub input_scroll_y: f32,
    pub input_scroll_x: f32,
    pub ensure_input_cursor_visible: bool,
    pub goal_col: Option<usize>,
    pub undo_stack: Vec<InputSnapshot>,
    pub redo_stack: Vec<InputSnapshot>,
    pub history_index: Option<usize>,
    pub draft_before_history: String,
    pub suggestions: Vec<CompletionItem>,
    pub suggestion_replace_from: usize,
    pub selected_suggestion: usize,
    pub suggestions_visible: bool,
    pub user_navigated_suggestions: bool,
    pub last_block_count: usize,
    pub scrollbar_visible: bool,
    pub scrollbar_seq: usize,
    pub folder_menu_open: bool,
    pub folder_submenu: Option<FolderSubmenu>,
    pub cached_enclosing: Vec<PathBuf>,
    pub cached_subfolders: Vec<PathBuf>,
}

impl BlockViewState {
    pub fn scroll_to_bottom(&mut self) {
        self.scroll_state.scroll_to_bottom();
    }

    pub fn scroll_to_bottom_if_sticky(&mut self) {
        self.scroll_state.scroll_to_bottom_if_sticky();
    }

    pub fn toggle_folder_menu(&mut self, cwd: &Path) {
        self.folder_menu_open = !self.folder_menu_open;
        self.folder_submenu = None;
        if self.folder_menu_open {
            self.cached_enclosing = cwd.ancestors().skip(1).map(Path::to_path_buf).collect();
            let mut subs = Vec::new();
            if let Ok(entries) = std::fs::read_dir(cwd) {
                for entry in entries.filter_map(Result::ok) {
                    if entry.file_type().ok().is_some_and(|ft| ft.is_dir()) {
                        subs.push(entry.path());
                    }
                }
            }
            subs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
            self.cached_subfolders = subs;
        }
    }
    /// Returns extracted quote metadata and typed character if output selection is armed
    /// for type-to-quote and `event` is a printable non-whitespace key.
    pub fn try_extract_quote_request(
        &self,
        event: &KeyDownEvent,
        session: &BlockTerminalSession,
    ) -> Option<(TerminalQuoteSelection, String)> {
        if !self.scroll_state.output_selection_armed
            || self.scroll_state.is_selecting
            || self.scroll_state.search_open
            || self.folder_menu_open
            || self.selected_input_text().is_some()
        {
            return None;
        }
        let mods = &event.keystroke.modifiers;
        if mods.platform || mods.control || mods.function {
            return None;
        }
        let ch = event.keystroke.key_char.as_deref()?;
        if ch.is_empty() || ch.chars().any(char::is_control) || ch.trim().is_empty() {
            return None;
        }
        let quote = self.scroll_state.extract_quote_selection(&session.blocks)?;
        Some((quote, ch.to_owned()))
    }

    pub fn refresh_completions(&mut self, session: &BlockTerminalSession) {
        if session.is_process_running || self.input_text.trim().is_empty() {
            self.hide_completions();
            return;
        }
        let (items, replace_from) = complete(
            &self.input_text,
            &session.current_directory,
            &session.command_history,
        );
        if items.is_empty() {
            self.hide_completions();
        } else {
            self.suggestions = items;
            self.suggestion_replace_from = replace_from;
            self.selected_suggestion = 0;
            self.user_navigated_suggestions = false;
            self.suggestions_visible = true;
        }
    }

    pub fn hide_completions(&mut self) {
        self.suggestions_visible = false;
        self.suggestions.clear();
        self.selected_suggestion = 0;
        self.user_navigated_suggestions = false;
    }

    pub fn apply_selected_completion(&mut self) -> bool {
        let Some(item) = self.suggestions.get(self.selected_suggestion).cloned() else {
            return false;
        };
        let prefix = &self.input_text[..self.suggestion_replace_from.min(self.input_text.len())];
        self.input_text = format!("{prefix}{}", item.insert_text);
        self.cursor_pos = self.input_text.len();
        self.ensure_input_cursor_visible = true;
        self.hide_completions();
        true
    }

    pub fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        session: &mut BlockTerminalSession,
        cx: &mut gpui::App,
    ) -> bool {
        let ks = &event.keystroke;
        let mods = &ks.modifiers;

        if mods.control && ks.key.eq_ignore_ascii_case("c") {
            if session.is_process_running {
                session.cancel_running();
            } else if !self.input_text.is_empty() {
                self.push_undo();
                self.input_text.clear();
                self.cursor_pos = 0;
                self.selection_anchor = None;
                self.goal_col = None;
                self.hide_completions();
            }
            return true;
        }

        if mods.platform {
            match ks.key.as_str() {
                "z" => {
                    let changed = if mods.shift { self.redo() } else { self.undo() };
                    if changed {
                        self.refresh_completions(session);
                    }
                    return true;
                }
                "a" => {
                    if !self.input_text.is_empty() {
                        self.selection_anchor = Some(0);
                        self.cursor_pos = self.input_text.len();
                        self.goal_col = None;
                    }
                    return true;
                }
                "x" => {
                    if let Some(selected) = self.selected_input_text() {
                        cx.write_to_clipboard(ClipboardItem::new_string(selected));
                        self.push_undo();
                        self.delete_selection();
                        self.refresh_completions(session);
                    }
                    return true;
                }
                "v" => {
                    if let Some(item) = cx.read_from_clipboard()
                        && let Some(text) = item.text()
                    {
                        self.insert_str(&text);
                        self.refresh_completions(session);
                    }
                    return true;
                }
                "c" => {
                    if let Some(selected) = self.selected_input_text() {
                        cx.write_to_clipboard(ClipboardItem::new_string(selected));
                    } else if let Some(selected) = self.scroll_state.selected_text(&session.blocks)
                    {
                        cx.write_to_clipboard(ClipboardItem::new_string(selected));
                    } else if !self.input_text.is_empty() {
                        cx.write_to_clipboard(ClipboardItem::new_string(self.input_text.clone()));
                    }
                    return true;
                }
                "f" => {
                    self.open_search(session);
                    return true;
                }
                "k" => {
                    session.clear();
                    self.scroll_state.reset_scroll();
                    return true;
                }
                "left" => {
                    let target = self.line_start_at(self.cursor_pos);
                    self.move_cursor_to(target, mods.shift, true);
                    return true;
                }
                "right" => {
                    let target = self.line_end_at(self.cursor_pos);
                    self.move_cursor_to(target, mods.shift, true);
                    return true;
                }
                "up" => {
                    self.move_cursor_to(0, mods.shift, true);
                    return true;
                }
                "down" => {
                    self.move_cursor_to(self.input_text.len(), mods.shift, true);
                    return true;
                }
                "backspace" => {
                    if self.input_selection_range().is_some() {
                        self.push_undo();
                        self.delete_selection();
                        self.refresh_completions(session);
                    } else {
                        let start = self.line_start_at(self.cursor_pos);
                        if start < self.cursor_pos {
                            self.push_undo();
                            self.input_text.drain(start..self.cursor_pos);
                            self.cursor_pos = start;
                            self.goal_col = None;
                            self.refresh_completions(session);
                        }
                    }
                    return true;
                }
                _ => return false,
            }
        }

        match ks.key.as_str() {
            "enter" => {
                if mods.shift {
                    self.insert_str("\n");
                    self.hide_completions();
                    return true;
                }
                if self.suggestions_visible && self.user_navigated_suggestions {
                    self.apply_selected_completion();
                    return true;
                }
                self.hide_completions();
                let cmd = std::mem::take(&mut self.input_text);
                self.cursor_pos = 0;
                self.selection_anchor = None;
                self.goal_col = None;
                self.undo_stack.clear();
                self.redo_stack.clear();
                self.history_index = None;
                self.draft_before_history.clear();
                session.execute(&cmd);
                return true;
            }
            "tab" => {
                if !self.suggestions_visible {
                    self.refresh_completions(session);
                }
                if self.suggestions_visible {
                    self.apply_selected_completion();
                }
                return true;
            }
            "escape" => {
                if self.suggestions_visible {
                    self.hide_completions();
                    return true;
                }
                if self.selection_anchor.take().is_some() {
                    return true;
                }
                if self.scroll_state.has_non_empty_selection() {
                    self.scroll_state.clear_selection();
                    return true;
                }
                return false;
            }
            "up" => {
                if self.suggestions_visible && !self.suggestions.is_empty() {
                    self.user_navigated_suggestions = true;
                    self.selected_suggestion = if self.selected_suggestion == 0 {
                        self.suggestions.len() - 1
                    } else {
                        self.selected_suggestion - 1
                    };
                    return true;
                }
                if self.move_cursor_vertical(-1, mods.shift) {
                    return true;
                }
                if !mods.shift {
                    self.navigate_history_up(&session.command_history);
                }
                return true;
            }
            "down" => {
                if self.suggestions_visible && !self.suggestions.is_empty() {
                    self.user_navigated_suggestions = true;
                    self.selected_suggestion =
                        (self.selected_suggestion + 1) % self.suggestions.len();
                    return true;
                }
                if self.move_cursor_vertical(1, mods.shift) {
                    return true;
                }
                if !mods.shift {
                    self.navigate_history_down(&session.command_history);
                }
                return true;
            }
            "backspace" => {
                if self.input_selection_range().is_some() {
                    self.push_undo();
                    self.delete_selection();
                    self.refresh_completions(session);
                } else if self.cursor_pos > 0 {
                    let prev = if mods.alt {
                        self.prev_word_boundary(self.cursor_pos)
                    } else {
                        self.prev_char_boundary(self.cursor_pos)
                    };
                    self.push_undo();
                    self.input_text.drain(prev..self.cursor_pos);
                    self.cursor_pos = prev;
                    self.goal_col = None;
                    self.refresh_completions(session);
                }
                return true;
            }
            "delete" => {
                if self.input_selection_range().is_some() {
                    self.push_undo();
                    self.delete_selection();
                    self.refresh_completions(session);
                } else if self.cursor_pos < self.input_text.len() {
                    let next = if mods.alt {
                        self.next_word_boundary(self.cursor_pos)
                    } else {
                        self.next_char_boundary(self.cursor_pos)
                    };
                    self.push_undo();
                    self.input_text.drain(self.cursor_pos..next);
                    self.goal_col = None;
                    self.refresh_completions(session);
                }
                return true;
            }
            "left" => {
                if !mods.shift
                    && !mods.alt
                    && let Some((start, _)) = self.input_selection_range()
                {
                    self.move_cursor_to(start, false, true);
                    return true;
                }
                let target = if mods.alt {
                    self.prev_word_boundary(self.cursor_pos)
                } else {
                    self.prev_char_boundary(self.cursor_pos)
                };
                self.move_cursor_to(target, mods.shift, true);
                return true;
            }
            "right" => {
                if !mods.shift
                    && !mods.alt
                    && let Some((_, end)) = self.input_selection_range()
                {
                    self.move_cursor_to(end, false, true);
                    return true;
                }
                let target = if mods.alt {
                    self.next_word_boundary(self.cursor_pos)
                } else {
                    self.next_char_boundary(self.cursor_pos)
                };
                self.move_cursor_to(target, mods.shift, true);
                return true;
            }
            "home" => {
                let target = self.line_start_at(self.cursor_pos);
                self.move_cursor_to(target, mods.shift, true);
                return true;
            }
            "end" => {
                let target = self.line_end_at(self.cursor_pos);
                self.move_cursor_to(target, mods.shift, true);
                return true;
            }
            "space" => {
                self.insert_str(" ");
                self.refresh_completions(session);
                return true;
            }
            _ => {}
        }

        if let Some(ch) = &ks.key_char
            && !mods.control
            && !mods.alt
        {
            self.insert_str(ch);
            self.refresh_completions(session);
            return true;
        }

        false
    }

    /// Opens search, pre-filling the query from the current input or block selection if non-empty.
    pub fn open_search(&mut self, session: &BlockTerminalSession) {
        let prefill = self
            .selected_input_text()
            .or_else(|| self.scroll_state.selected_text(&session.blocks))
            .and_then(|s| {
                let line = s.lines().next().unwrap_or("").trim();
                (!line.is_empty()).then(|| line.to_owned())
            });
        if let Some(q) = prefill {
            self.scroll_state.search_query = q;
            self.scroll_state.active_search_match = 0;
        }
        self.scroll_state.search_open = true;
        self.scroll_state.update_search_matches(&session.blocks);
        if let Some(m) = self
            .scroll_state
            .search_matches
            .get(self.scroll_state.active_search_match)
            .copied()
        {
            self.scroll_state
                .scroll_to_line(m.block_idx, m.line_idx, &session.blocks);
        }
    }

    fn refresh_search_and_scroll(&mut self, session: &BlockTerminalSession) {
        self.scroll_state.update_search_matches(&session.blocks);
        if let Some(m) = self
            .scroll_state
            .search_matches
            .get(self.scroll_state.active_search_match)
            .copied()
        {
            self.scroll_state
                .scroll_to_line(m.block_idx, m.line_idx, &session.blocks);
        }
    }

    /// Handles keyboard input when the terminal output search bar is focused.
    pub fn handle_search_key_down(
        &mut self,
        event: &KeyDownEvent,
        session: &BlockTerminalSession,
        cx: &mut gpui::App,
    ) -> bool {
        let ks = &event.keystroke;
        let mods = &ks.modifiers;

        if mods.platform {
            match ks.key.as_str() {
                "f" => {
                    self.open_search(session);
                    return true;
                }
                "v" => {
                    if let Some(item) = cx.read_from_clipboard()
                        && let Some(text) = item.text()
                    {
                        let single = text.lines().next().unwrap_or("");
                        if !single.is_empty() {
                            self.scroll_state.search_query.push_str(single);
                            self.refresh_search_and_scroll(session);
                        }
                    }
                    return true;
                }
                "backspace" => {
                    if !self.scroll_state.search_query.is_empty() {
                        self.scroll_state.search_query.clear();
                        self.refresh_search_and_scroll(session);
                    }
                    return true;
                }
                _ => return false,
            }
        }

        match ks.key.as_str() {
            "escape" => {
                self.scroll_state.close_search();
                return true;
            }
            "enter" => {
                if mods.shift {
                    self.scroll_state.prev_search_match(&session.blocks);
                } else {
                    self.scroll_state.next_search_match(&session.blocks);
                }
                return true;
            }
            "up" => {
                self.scroll_state.prev_search_match(&session.blocks);
                return true;
            }
            "down" => {
                self.scroll_state.next_search_match(&session.blocks);
                return true;
            }
            "backspace" => {
                if mods.alt {
                    let q = &mut self.scroll_state.search_query;
                    while q.chars().last().is_some_and(char::is_whitespace) {
                        q.pop();
                    }
                    while q.chars().last().is_some_and(|c| !c.is_whitespace()) {
                        q.pop();
                    }
                } else {
                    self.scroll_state.search_query.pop();
                }
                self.refresh_search_and_scroll(session);
                return true;
            }
            "space" => {
                self.scroll_state.search_query.push(' ');
                self.refresh_search_and_scroll(session);
                return true;
            }
            _ => {}
        }

        if let Some(ch) = &ks.key_char
            && !mods.control
            && !mods.alt
        {
            self.scroll_state.search_query.push_str(ch);
            self.refresh_search_and_scroll(session);
            return true;
        }

        false
    }

    pub fn input_selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.selection_anchor?.min(self.input_text.len());
        let head = self.cursor_pos.min(self.input_text.len());
        if anchor == head {
            None
        } else if anchor < head {
            Some((anchor, head))
        } else {
            Some((head, anchor))
        }
    }

    pub fn selected_input_text(&self) -> Option<String> {
        let (start, end) = self.input_selection_range()?;
        Some(self.input_text[start..end].to_owned())
    }

    fn push_undo(&mut self) {
        self.undo_stack.push(InputSnapshot {
            text: self.input_text.clone(),
            cursor_pos: self.cursor_pos,
            selection_anchor: self.selection_anchor,
        });
        if self.undo_stack.len() > 200 {
            self.undo_stack.remove(0);
        }
        self.redo_stack.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo_stack.pop() else {
            return false;
        };
        self.redo_stack.push(InputSnapshot {
            text: std::mem::take(&mut self.input_text),
            cursor_pos: self.cursor_pos,
            selection_anchor: self.selection_anchor,
        });
        self.input_text = prev.text;
        self.cursor_pos = prev.cursor_pos.min(self.input_text.len());
        self.selection_anchor = prev.selection_anchor.map(|a| a.min(self.input_text.len()));
        self.goal_col = None;
        self.ensure_input_cursor_visible = true;
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo_stack.pop() else {
            return false;
        };
        self.undo_stack.push(InputSnapshot {
            text: std::mem::take(&mut self.input_text),
            cursor_pos: self.cursor_pos,
            selection_anchor: self.selection_anchor,
        });
        self.input_text = next.text;
        self.cursor_pos = next.cursor_pos.min(self.input_text.len());
        self.selection_anchor = next.selection_anchor.map(|a| a.min(self.input_text.len()));
        self.goal_col = None;
        self.ensure_input_cursor_visible = true;
        true
    }

    fn delete_selection(&mut self) -> bool {
        let Some((start, end)) = self.input_selection_range() else {
            return false;
        };
        self.input_text.drain(start..end);
        self.cursor_pos = start;
        self.selection_anchor = None;
        self.goal_col = None;
        self.ensure_input_cursor_visible = true;
        true
    }

    fn move_cursor_to(&mut self, next_pos: usize, extend_selection: bool, clear_goal: bool) {
        let clamped = next_pos.min(self.input_text.len());
        if extend_selection {
            if self.selection_anchor.is_none() {
                self.selection_anchor = Some(self.cursor_pos.min(self.input_text.len()));
            }
        } else {
            self.selection_anchor = None;
        }
        self.cursor_pos = clamped;
        if clear_goal {
            self.goal_col = None;
        }
        self.ensure_input_cursor_visible = true;
    }

    pub fn insert_str(&mut self, text: &str) {
        self.push_undo();
        self.delete_selection();
        let pos = self.cursor_pos.min(self.input_text.len());
        self.input_text.insert_str(pos, text);
        self.cursor_pos = pos + text.len();
        self.selection_anchor = None;
        self.goal_col = None;
        self.history_index = None;
        self.ensure_input_cursor_visible = true;
    }

    /// Moves `cursor_pos` up (`-1`) or down (`+1`) by one line in multiline input.
    /// Preserves `goal_col` across consecutive vertical moves through shorter lines.
    /// Returns `false` if already on the first/last line so caller can fall back to history.
    pub fn move_cursor_vertical(&mut self, delta: isize, extend_selection: bool) -> bool {
        if !self.input_text.contains('\n') {
            return false;
        }
        let pos = self.cursor_pos.min(self.input_text.len());
        let line_start = self.line_start_at(pos);
        let col_chars = *self
            .goal_col
            .get_or_insert_with(|| self.input_text[line_start..pos].chars().count());

        if delta < 0 {
            if line_start == 0 {
                return false;
            }
            let prev_end = line_start - 1;
            let prev_start = self.line_start_at(prev_end);
            let target_byte = self.input_text[prev_start..prev_end]
                .char_indices()
                .nth(col_chars)
                .map_or(prev_end, |(off, _)| prev_start + off);
            self.move_cursor_to(target_byte, extend_selection, false);
            true
        } else {
            let Some(rel_nl) = self.input_text[pos..].find('\n') else {
                return false;
            };
            let next_start = pos + rel_nl + 1;
            let next_end = self.line_end_at(next_start);
            let target_byte = self.input_text[next_start..next_end]
                .char_indices()
                .nth(col_chars)
                .map_or(next_end, |(off, _)| next_start + off);
            self.move_cursor_to(target_byte, extend_selection, false);
            true
        }
    }

    fn line_start_at(&self, idx: usize) -> usize {
        let p = idx.min(self.input_text.len());
        self.input_text[..p].rfind('\n').map_or(0, |i| i + 1)
    }

    fn line_end_at(&self, idx: usize) -> usize {
        let p = idx.min(self.input_text.len());
        self.input_text[p..]
            .find('\n')
            .map_or(self.input_text.len(), |i| p + i)
    }

    fn prev_word_boundary(&self, idx: usize) -> usize {
        let mut p = idx.min(self.input_text.len());
        while p > 0 {
            let prev = self.prev_char_boundary(p);
            let ch = self.input_text[prev..p].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            p = prev;
        }
        while p > 0 {
            let prev = self.prev_char_boundary(p);
            let ch = self.input_text[prev..p].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            p = prev;
        }
        p
    }

    fn next_word_boundary(&self, idx: usize) -> usize {
        let mut p = idx.min(self.input_text.len());
        while p < self.input_text.len() {
            let next = self.next_char_boundary(p);
            let ch = self.input_text[p..next].chars().next().unwrap_or(' ');
            if !ch.is_whitespace() {
                break;
            }
            p = next;
        }
        while p < self.input_text.len() {
            let next = self.next_char_boundary(p);
            let ch = self.input_text[p..next].chars().next().unwrap_or(' ');
            if ch.is_whitespace() {
                break;
            }
            p = next;
        }
        p
    }

    fn prev_char_boundary(&self, idx: usize) -> usize {
        let mut p = idx.min(self.input_text.len());
        if p == 0 {
            return 0;
        }
        p -= 1;
        while p > 0 && !self.input_text.is_char_boundary(p) {
            p -= 1;
        }
        p
    }

    fn next_char_boundary(&self, idx: usize) -> usize {
        let mut p = idx.min(self.input_text.len());
        if p >= self.input_text.len() {
            return self.input_text.len();
        }
        p += 1;
        while p < self.input_text.len() && !self.input_text.is_char_boundary(p) {
            p += 1;
        }
        p
    }

    fn navigate_history_up(&mut self, history: &[String]) {
        if history.is_empty() {
            return;
        }
        let next_idx = match self.history_index {
            None => {
                self.draft_before_history = self.input_text.clone();
                history.len() - 1
            }
            Some(0) => 0,
            Some(idx) => idx - 1,
        };
        self.history_index = Some(next_idx);
        self.input_text = history[next_idx].clone();
        self.cursor_pos = self.input_text.len();
        self.selection_anchor = None;
        self.goal_col = None;
        self.hide_completions();
    }

    fn navigate_history_down(&mut self, history: &[String]) {
        let Some(idx) = self.history_index else {
            return;
        };
        if idx + 1 < history.len() {
            let next_idx = idx + 1;
            self.history_index = Some(next_idx);
            self.input_text = history[next_idx].clone();
        } else {
            self.history_index = None;
            self.input_text = std::mem::take(&mut self.draft_before_history);
        }
        self.cursor_pos = self.input_text.len();
        self.selection_anchor = None;
        self.goal_col = None;
        self.hide_completions();
    }
}

/// Renders the MultiBuffer block terminal body + floating bottom input bar.
#[allow(clippy::too_many_arguments)]
pub fn render_block_terminal<V: 'static>(
    tab_id: u64,
    session: &BlockTerminalSession,
    state: &BlockViewState,
    theme: TerminalTheme,
    input_focus: &FocusHandle,
    is_input_focused: bool,
    search_focus: &FocusHandle,
    get_session: fn(&V) -> Option<&BlockTerminalSession>,
    get_scroll_state: fn(&V) -> Option<&TerminalScrollState>,
    get_scroll_state_mut: fn(&mut V) -> Option<&mut TerminalScrollState>,
    get_view_state: fn(&V) -> Option<&BlockViewState>,
    get_view_state_mut: fn(&mut V) -> Option<&mut BlockViewState>,
    get_inline_slots: fn(&V) -> &[TerminalInlineQuoteSlot],
    on_resize_slot: impl Fn(&mut V, u64, usize, &mut Context<V>) + 'static,
    on_toggle_collapse: impl Fn(&mut V, u64, &mut Window, &mut Context<V>) + Copy + 'static,
    on_copy_block: impl Fn(&mut V, u64, &mut Window, &mut Context<V>) + Copy + 'static,
    on_apply_suggestion: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Copy + 'static,
    on_submit: impl Fn(&mut V, &mut Window, &mut Context<V>) + Copy + 'static,
    on_cancel: impl Fn(&mut V, &mut Window, &mut Context<V>) + Copy + 'static,
    on_switch_interactive: impl Fn(&mut V, &mut Window, &mut Context<V>) + Copy + 'static,
    on_input_key: impl Fn(&mut V, &KeyDownEvent, &mut Window, &mut Context<V>) + 'static,
    on_search_key: impl Fn(&mut V, &KeyDownEvent, &mut Window, &mut Context<V>) + 'static,
    on_search_action: impl Fn(&mut V, SearchAction, &mut Window, &mut Context<V>) + Copy + 'static,
    on_folder_action: impl Fn(&mut V, FolderMenuAction, &mut Window, &mut Context<V>) + Copy + 'static,
    cx: &mut Context<V>,
) -> impl IntoElement {
    let search_bar = if state.scroll_state.search_open {
        let total = state.scroll_state.search_matches.len();
        let count_text = if state.scroll_state.search_query.is_empty() {
            String::new()
        } else if total == 0 {
            "0/0".to_owned()
        } else {
            format!("{}/{}", state.scroll_state.active_search_match + 1, total)
        };
        Some(
            div()
                .id(("term-search-bar", tab_id))
                .absolute()
                .top(px(8.0))
                .right(px(12.0))
                .h(px(28.0))
                .px(px(8.0))
                .rounded(px(7.0))
                .bg(theme.header_background)
                .border_1()
                .border_color(theme.header_border)
                .shadow_md()
                .flex()
                .items_center()
                .gap(px(6.0))
                .track_focus(search_focus)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        on_search_action(this, SearchAction::FocusSearch, window, cx);
                    }),
                )
                .on_key_down(
                    cx.listener(move |this, ev, window, cx| on_search_key(this, ev, window, cx)),
                )
                .child(
                    div()
                        .w(px(140.0))
                        .font_family("Menlo")
                        .text_size(px(11.5))
                        .text_color(if state.scroll_state.search_query.is_empty() {
                            theme.gutter_foreground
                        } else {
                            theme.foreground
                        })
                        .truncate()
                        .child(if state.scroll_state.search_query.is_empty() {
                            "Find in terminal...".to_owned()
                        } else {
                            state.scroll_state.search_query.clone()
                        }),
                )
                .child(
                    div()
                        .w(px(56.0))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
                        .font_family("Menlo")
                        .text_size(px(10.5))
                        .text_color(theme.gutter_foreground)
                        .truncate()
                        .child(count_text),
                )
                .child(
                    div()
                        .id(("term-search-prev", tab_id))
                        .px(px(4.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .hover(|s| s.bg(theme.foreground.alpha(0.08)))
                        .cursor(CursorStyle::PointingHand)
                        .text_size(px(11.0))
                        .text_color(theme.gutter_foreground)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                on_search_action(this, SearchAction::Prev, window, cx);
                            }),
                        )
                        .child("↑"),
                )
                .child(
                    div()
                        .id(("term-search-next", tab_id))
                        .px(px(4.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .hover(|s| s.bg(theme.foreground.alpha(0.08)))
                        .cursor(CursorStyle::PointingHand)
                        .text_size(px(11.0))
                        .text_color(theme.gutter_foreground)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                on_search_action(this, SearchAction::Next, window, cx);
                            }),
                        )
                        .child("↓"),
                )
                .child(
                    div()
                        .id(("term-search-close", tab_id))
                        .px(px(4.0))
                        .py(px(1.0))
                        .rounded(px(4.0))
                        .hover(|s| s.bg(theme.foreground.alpha(0.08)))
                        .cursor(CursorStyle::PointingHand)
                        .text_size(px(11.0))
                        .text_color(theme.gutter_foreground)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                on_search_action(this, SearchAction::Close, window, cx);
                            }),
                        )
                        .child("×"),
                ),
        )
    } else {
        None
    };

    let blocks_area = if session.blocks.is_empty() {
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_1p5()
            .px_4()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground.alpha(0.6))
                    .child("Block Terminal"),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.gutter_foreground)
                    .child("Run a command below, or switch to Interactive mode for full PTY."),
            )
            .into_any_element()
    } else {
        div()
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .cursor(if state.scroll_state.hovered_button.is_some() {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            })
            .child(TerminalBlocksElement {
                view: cx.entity().clone(),
                theme,
                input_focus: input_focus.clone(),
                get_session,
                get_scroll_state,
                get_scroll_state_mut,
                get_inline_slots,
                on_resize_slot: Rc::new(on_resize_slot),
                on_toggle_collapse: Rc::new(on_toggle_collapse),
                on_copy_block: Rc::new(on_copy_block),
            })
            .when_some(search_bar, gpui::ParentElement::child)
            .into_any_element()
    };

    let folder = folder_display_name(&session.current_directory);
    let placeholder = if session.is_process_running {
        "Send stdin to running process..."
    } else {
        ""
    };

    let suggestions_card = if state.suggestions_visible && !state.suggestions.is_empty() {
        let mut card = div()
            .w(px(280.0))
            .max_w_full()
            .mb(px(4.0))
            .rounded(px(7.0))
            .bg(theme.header_background)
            .border_1()
            .border_color(theme.header_border)
            .shadow_md()
            .p(px(4.0))
            .flex()
            .flex_col()
            .gap(px(2.0));

        for (idx, item) in state.suggestions.iter().enumerate() {
            let is_selected = idx == state.selected_suggestion;
            let row_bg = if is_selected {
                theme.accent.alpha(0.18)
            } else {
                gpui::transparent_black().into()
            };
            card = card.child(
                div()
                    .id(("term-sug", idx))
                    .w_full()
                    .px(px(6.0))
                    .py(px(4.0))
                    .rounded(px(5.0))
                    .bg(row_bg)
                    .hover(|s| s.bg(theme.foreground.alpha(0.07)))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            on_apply_suggestion(this, idx, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .min_w_0()
                            .child(
                                div()
                                    .px(px(4.0))
                                    .py(px(1.0))
                                    .rounded(px(3.0))
                                    .bg(theme.gutter_foreground.alpha(0.2))
                                    .text_size(px(9.5))
                                    .text_color(theme.gutter_foreground)
                                    .child(item.kind.badge()),
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_size(px(11.5))
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(item.label.clone()),
                            ),
                    )
                    .when_some(item.detail.clone(), |el, detail| {
                        el.child(
                            div()
                                .text_size(px(10.0))
                                .text_color(theme.gutter_foreground)
                                .truncate()
                                .child(detail),
                        )
                    }),
            );
        }
        Some(card)
    } else {
        None
    };

    let is_multiline = state.input_text.contains('\n');
    let input_content = div().flex_1().min_w_0().child(TerminalInputElement {
        view: cx.entity().clone(),
        theme,
        input_focus: input_focus.clone(),
        is_focused: is_input_focused,
        placeholder: placeholder.to_owned(),
        get_view_state,
        get_view_state_mut,
    });

    let action_button = if session.is_process_running {
        div()
            .id(("term-cancel", tab_id))
            .px(px(7.0))
            .py(px(3.0))
            .rounded(px(5.0))
            .bg(theme.failure.alpha(0.18))
            .hover(|s| s.bg(theme.failure.alpha(0.28)))
            .cursor(CursorStyle::PointingHand)
            .text_size(px(10.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.failure)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| on_cancel(this, window, cx)),
            )
            .child("Ctrl+C")
            .into_any_element()
    } else {
        div()
            .id(("term-folder-badge", tab_id))
            .px(px(6.0))
            .py(px(3.0))
            .rounded(px(5.0))
            .hover(|s| s.bg(theme.foreground.alpha(0.08)))
            .when(state.folder_menu_open, |el| {
                el.bg(theme.foreground.alpha(0.10))
            })
            .cursor(CursorStyle::PointingHand)
            .flex()
            .items_center()
            .gap(px(5.0))
            .flex_shrink_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    on_folder_action(this, FolderMenuAction::ToggleMenu, window, cx);
                }),
            )
            .child(icon_svg(ICON_FOLDER, 12.0, theme.foreground.alpha(0.75)))
            .child(
                div()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground.alpha(0.85))
                    .child(folder),
            )
            .into_any_element()
    };
    let _ = (on_submit, on_switch_interactive);

    let focus_for_click = input_focus.clone();
    let input_bar = div()
        .w_full()
        .px(px(10.0))
        .pb(px(8.0))
        .pt(px(4.0))
        .flex()
        .flex_col()
        .when_some(suggestions_card, gpui::ParentElement::child)
        .child(
            div()
                .id(("term-input-bar", tab_id))
                .w_full()
                .min_h(px(30.0))
                .px(px(10.0))
                .py(px(5.0))
                .rounded(px(7.0))
                .flex()
                .when(is_multiline, |el| el.items_start())
                .when(!is_multiline, |el| el.items_center())
                .gap(px(8.0))
                .cursor(CursorStyle::IBeam)
                .track_focus(input_focus)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        window.focus(&focus_for_click, cx);
                        if let Some(state) = get_view_state_mut(this) {
                            state.scroll_state.output_selection_armed = false;
                        }
                        cx.notify();
                    }),
                )
                .on_key_down(
                    cx.listener(move |this, ev, window, cx| on_input_key(this, ev, window, cx)),
                )
                .child(
                    div()
                        .h(px(18.0))
                        .flex()
                        .items_center()
                        .font_family("Menlo")
                        .text_size(px(12.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(theme.accent)
                        .flex_shrink_0()
                        .child(">"),
                )
                .child(input_content)
                .child(action_button),
        );

    let folder_popover = if state.folder_menu_open {
        Some(render_folder_menu(
            tab_id,
            &session.current_directory,
            state,
            theme,
            on_folder_action,
            cx,
        ))
    } else {
        None
    };

    div()
        .relative()
        .size_full()
        .bg(theme.background)
        .flex()
        .flex_col()
        .min_h_0()
        .when(state.folder_menu_open, |el| {
            el.on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    on_folder_action(this, FolderMenuAction::CloseMenu, window, cx);
                }),
            )
        })
        .child(blocks_area)
        .child(input_bar)
        .when_some(folder_popover, gpui::ParentElement::child)
}

fn render_folder_menu<
    V: 'static,
    T: Fn(&mut V, FolderMenuAction, &mut Window, &mut Context<V>) + Copy + 'static,
>(
    tab_id: u64,
    cwd: &Path,
    state: &BlockViewState,
    theme: TerminalTheme,
    on_folder_action: T,
    cx: &mut Context<V>,
) -> impl IntoElement + use<V, T> {
    let has_parent = cwd.parent().is_some();
    let subfolders_count = state.cached_subfolders.len();
    let active_sub = state.folder_submenu;

    let menu_item = |id: (&'static str, u64),
                     label: String,
                     action: FolderMenuAction,
                     has_chevron: bool,
                     enabled: bool| {
        let row_bg = if matches!(
            (&action, active_sub),
            (FolderMenuAction::OpenSubmenu(Some(s1)), Some(s2)) if *s1 == s2
        ) {
            theme.foreground.alpha(0.09)
        } else {
            gpui::transparent_black().into()
        };

        div()
            .id(id)
            .w_full()
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(5.0))
            .bg(row_bg)
            .when(enabled, |el| {
                el.hover(|s| s.bg(theme.foreground.alpha(0.09)))
                    .cursor(CursorStyle::PointingHand)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            on_folder_action(this, action.clone(), window, cx);
                        }),
                    )
            })
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(if enabled {
                        theme.foreground
                    } else {
                        theme.gutter_foreground
                    })
                    .truncate()
                    .child(label),
            )
            .when(has_chevron, |el| {
                el.child(icon_svg(ICON_CHEVRON_RIGHT, 11.0, theme.gutter_foreground))
            })
    };

    let main_menu = div()
        .id(("folder-menu", tab_id))
        .w(px(200.0))
        .rounded(px(8.0))
        .bg(theme.header_background)
        .border_1()
        .border_color(theme.header_border)
        .shadow_lg()
        .p(px(4.0))
        .flex()
        .flex_col()
        .gap(px(1.0))
        .child(menu_item(
            ("fm-choose", tab_id),
            "Choose Folder...".to_owned(),
            FolderMenuAction::ChooseFolder,
            false,
            true,
        ))
        .child(menu_item(
            ("fm-reveal", tab_id),
            "Reveal in Finder".to_owned(),
            FolderMenuAction::RevealInFinder,
            false,
            true,
        ))
        .child(menu_item(
            ("fm-copy", tab_id),
            "Copy Path".to_owned(),
            FolderMenuAction::CopyPath,
            false,
            true,
        ))
        .child(
            div()
                .w_full()
                .h(px(1.0))
                .my(px(3.0))
                .bg(theme.header_border),
        )
        .child(menu_item(
            ("fm-parent", tab_id),
            "Go to Parent (..)".to_owned(),
            FolderMenuAction::GoToParent,
            false,
            has_parent,
        ))
        .child(menu_item(
            ("fm-home", tab_id),
            "Go to Home (~)".to_owned(),
            FolderMenuAction::GoToHome,
            false,
            true,
        ))
        .child(
            div()
                .w_full()
                .h(px(1.0))
                .my(px(3.0))
                .bg(theme.header_border),
        )
        .child(menu_item(
            ("fm-enclosing", tab_id),
            "Enclosing Folders".to_owned(),
            FolderMenuAction::OpenSubmenu(Some(FolderSubmenu::Enclosing)),
            true,
            !state.cached_enclosing.is_empty(),
        ))
        .child(menu_item(
            ("fm-subfolders", tab_id),
            format!("Subfolders ({subfolders_count})"),
            FolderMenuAction::OpenSubmenu(Some(FolderSubmenu::Subfolders)),
            true,
            subfolders_count > 0,
        ));

    let submenu_el = active_sub.map(|sub| {
        let paths: &[PathBuf] = match sub {
            FolderSubmenu::Enclosing => &state.cached_enclosing,
            FolderSubmenu::Subfolders => &state.cached_subfolders,
        };
        let mut sub_box = div()
            .id(("folder-submenu", tab_id))
            .w(px(200.0))
            .max_h(px(260.0))
            .overflow_y_scroll()
            .rounded(px(8.0))
            .bg(theme.header_background)
            .border_1()
            .border_color(theme.header_border)
            .shadow_lg()
            .p(px(4.0))
            .flex()
            .flex_col()
            .gap(px(1.0));

        for (idx, path) in paths.iter().enumerate() {
            let name = folder_display_name(path);
            let p = path.clone();
            sub_box = sub_box.child(
                div()
                    .id(("fm-sub-item", (tab_id << 16) ^ (idx as u64)))
                    .w_full()
                    .px(px(8.0))
                    .py(px(5.0))
                    .rounded(px(5.0))
                    .hover(|s| s.bg(theme.foreground.alpha(0.09)))
                    .cursor(CursorStyle::PointingHand)
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            on_folder_action(
                                this,
                                FolderMenuAction::SelectFolder(p.clone()),
                                window,
                                cx,
                            );
                        }),
                    )
                    .child(icon_svg(ICON_FOLDER, 12.0, theme.foreground.alpha(0.75)))
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.foreground)
                            .truncate()
                            .child(name),
                    ),
            );
        }
        sub_box
    });

    div()
        .absolute()
        .bottom(px(44.0))
        .right(px(10.0))
        .flex()
        .items_end()
        .gap(px(6.0))
        .when_some(submenu_el, gpui::ParentElement::child)
        .child(main_menu)
}

const INPUT_LINE_H: f32 = 18.0;
const INPUT_MAX_H: f32 = 136.0;

struct TerminalInputElement<V: 'static> {
    view: Entity<V>,
    theme: TerminalTheme,
    input_focus: FocusHandle,
    is_focused: bool,
    placeholder: String,
    get_view_state: fn(&V) -> Option<&BlockViewState>,
    get_view_state_mut: fn(&mut V) -> Option<&mut BlockViewState>,
}

fn input_line_offsets(text: &str) -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    let mut start = 0usize;
    for part in text.split('\n') {
        let end = start + part.len();
        out.push((start, end));
        start = end + 1;
    }
    out
}

fn hit_test_input_pos(
    pos: Point<Pixels>,
    bounds: Bounds<Pixels>,
    text: &str,
    scroll_y: f32,
    scroll_x: f32,
    shaped_lines: &[ShapedLine],
) -> usize {
    let offsets = input_line_offsets(text);
    if offsets.is_empty() {
        return 0;
    }
    let rel_y = f32::from(pos.y - bounds.origin.y) + scroll_y;
    let line_idx = clamp_finite_f32(
        (rel_y / INPUT_LINE_H).floor(),
        0.0,
        (offsets.len() - 1) as f32,
    ) as usize;
    let (start, end) = offsets[line_idx];
    let rel_x = (pos.x - bounds.origin.x + px(scroll_x)).max(px(0.0));
    let col = shaped_lines
        .get(line_idx)
        .map_or(0, |s| s.closest_index_for_x(rel_x));
    clamp_char_boundary(&text[start..end], col) + start
}

impl<V: 'static> Element for TerminalInputElement<V> {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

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
        let line_count = {
            let v = self.view.read(cx);
            (self.get_view_state)(v).map_or(1, |s| s.input_text.split('\n').count().max(1))
        };
        let height = (line_count as f32 * INPUT_LINE_H).min(INPUT_MAX_H);
        let style = gpui::Style {
            size: gpui::Size {
                width: gpui::relative(1.0).into(),
                height: px(height).into(),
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
        _cx: &mut App,
    ) -> Self::PrepaintState {
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let get_view_state = self.get_view_state;
        let get_view_state_mut = self.get_view_state_mut;
        let theme = self.theme;
        let term_font = font("Menlo");

        let (input_text, cursor_pos, sel_range, raw_scroll_y, raw_scroll_x, ensure_cursor) = {
            let v = self.view.read(cx);
            let Some(state) = get_view_state(v) else {
                return;
            };
            (
                state.input_text.clone(),
                state.cursor_pos.min(state.input_text.len()),
                state.input_selection_range(),
                state.input_scroll_y,
                state.input_scroll_x,
                state.ensure_input_cursor_visible,
            )
        };

        let offsets = input_line_offsets(&input_text);
        let total_h = offsets.len() as f32 * INPUT_LINE_H;
        let vp_h = f32::from(bounds.size.height);
        let vp_w = f32::from(bounds.size.width).max(1.0);
        let max_scroll = (total_h - vp_h).max(0.0);

        let shaped_lines: Vec<ShapedLine> = offsets
            .iter()
            .map(|&(s, e)| {
                let slice = &input_text[s..e];
                let run = TextRun {
                    len: slice.len(),
                    font: term_font.clone(),
                    color: theme.foreground.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                window.text_system().shape_line(
                    SharedString::from(slice.to_owned()),
                    px(12.0),
                    &[run],
                    None,
                )
            })
            .collect();

        let max_line_w = shaped_lines
            .iter()
            .map(|s| f32::from(s.width))
            .fold(0.0_f32, f32::max);
        let max_scroll = if max_scroll.is_finite() {
            max_scroll.max(0.0)
        } else {
            0.0
        };
        let max_scroll_x = if max_line_w.is_finite() && vp_w.is_finite() {
            (max_line_w + 6.0 - vp_w).max(0.0)
        } else {
            0.0
        };

        let mut scroll_y = clamp_finite_f32(raw_scroll_y, 0.0, max_scroll);
        let mut scroll_x = clamp_finite_f32(raw_scroll_x, 0.0, max_scroll_x);

        if ensure_cursor
            && let Some((c_line_idx, &(l_start, _))) = offsets
                .iter()
                .enumerate()
                .find(|&(_, &(s, e))| cursor_pos >= s && cursor_pos <= e)
        {
            let c_top = c_line_idx as f32 * INPUT_LINE_H;
            let c_bot = c_top + INPUT_LINE_H;
            if c_top < scroll_y {
                scroll_y = c_top;
            } else if c_bot > scroll_y + vp_h {
                scroll_y = clamp_finite_f32(c_bot - vp_h, 0.0, max_scroll);
            }

            if let Some(shaped) = shaped_lines.get(c_line_idx) {
                let cx_px = f32::from(shaped.x_for_index(cursor_pos - l_start));
                if cx_px < scroll_x + 4.0 {
                    scroll_x = (cx_px - 8.0).max(0.0);
                } else if cx_px + 4.0 > scroll_x + vp_w {
                    scroll_x = clamp_finite_f32(cx_px + 8.0 - vp_w, 0.0, max_scroll_x);
                }
            }
        }

        if ensure_cursor
            || (scroll_y - raw_scroll_y).abs() > 0.01
            || (scroll_x - raw_scroll_x).abs() > 0.01
        {
            self.view.update(cx, |this, _| {
                if let Some(state) = get_view_state_mut(this) {
                    state.input_scroll_y = scroll_y;
                    state.input_scroll_x = scroll_x;
                    state.ensure_input_cursor_visible = false;
                }
            });
        }

        // Scroll wheel for tall or wide multiline input
        let view_scroll = self.view.clone();
        let scroll_hitbox = hitbox.clone();
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || (max_scroll <= 0.0 && max_scroll_x <= 0.0)
                || !scroll_hitbox.should_handle_scroll(window)
            {
                return;
            }
            let (mut dx, mut dy) = match event.delta {
                ScrollDelta::Pixels(pt) => (f32::from(pt.x), f32::from(pt.y)),
                ScrollDelta::Lines(pt) => (pt.x * 24.0, pt.y * INPUT_LINE_H * 2.0),
            };
            if !dx.is_finite() {
                dx = 0.0;
            }
            if !dy.is_finite() {
                dy = 0.0;
            }
            if event.modifiers.shift && dx == 0.0 && dy != 0.0 {
                dx = dy;
                dy = 0.0;
            }
            if (dy.abs() < 0.01 || max_scroll <= 0.0) && (dx.abs() < 0.01 || max_scroll_x <= 0.0) {
                return;
            }
            view_scroll.update(cx, |this, cx| {
                if let Some(state) = get_view_state_mut(this) {
                    if max_scroll > 0.0 && dy.abs() >= 0.01 {
                        state.input_scroll_y =
                            clamp_finite_f32(state.input_scroll_y - dy, 0.0, max_scroll);
                    }
                    if max_scroll_x > 0.0 && dx.abs() >= 0.01 {
                        state.input_scroll_x =
                            clamp_finite_f32(state.input_scroll_x - dx, 0.0, max_scroll_x);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }
            });
        });

        // Mouse down: focus, place cursor, double-click word, triple-click line, shift+click
        let view_down = self.view.clone();
        let down_hitbox = hitbox.clone();
        let focus_down = self.input_focus.clone();
        let shaped_down = shaped_lines.clone();
        let text_down = input_text.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !down_hitbox.is_hovered(window)
            {
                return;
            }
            window.focus(&focus_down, cx);
            let idx = hit_test_input_pos(
                event.position,
                bounds,
                &text_down,
                scroll_y,
                scroll_x,
                &shaped_down,
            );
            view_down.update(cx, |this, cx| {
                let Some(state) = get_view_state_mut(this) else {
                    return;
                };
                state.scroll_state.output_selection_armed = false;
                let idx = clamp_char_boundary(&state.input_text, idx);
                let line_start = state.input_text[..idx].rfind('\n').map_or(0, |i| i + 1);
                let line_end = state.input_text[idx..]
                    .find('\n')
                    .map_or(state.input_text.len(), |i| idx + i);
                match event.click_count {
                    2 => {
                        let rel_range = word_range_at(
                            &state.input_text[line_start..line_end],
                            idx - line_start,
                        );
                        let base_start = line_start + rel_range.start;
                        let base_end = line_start + rel_range.end;
                        state.selection_anchor = Some(base_start);
                        state.cursor_pos = base_end;
                        state.input_selection_mode = InputSelectionMode::Word {
                            base_start,
                            base_end,
                        };
                    }
                    n if n >= 3 => {
                        state.selection_anchor = Some(line_start);
                        state.cursor_pos = line_end;
                        state.input_selection_mode = InputSelectionMode::Line {
                            base_start: line_start,
                            base_end: line_end,
                        };
                    }
                    _ => {
                        state.input_selection_mode = InputSelectionMode::Char;
                        if event.modifiers.shift {
                            if state.selection_anchor.is_none() {
                                state.selection_anchor = Some(state.cursor_pos);
                            }
                        } else {
                            state.selection_anchor = None;
                        }
                        state.cursor_pos = idx;
                    }
                }
                state.goal_col = None;
                state.is_selecting_input = true;
                cx.notify();
                cx.stop_propagation();
            });
        });

        // Mouse move: drag selection
        let view_move = self.view.clone();
        let shaped_move = shaped_lines.clone();
        let text_move = input_text.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            let is_selecting = {
                let v = view_move.read(cx);
                get_view_state(v).is_some_and(|s| s.is_selecting_input)
            };
            if !is_selecting {
                return;
            }
            if !event.dragging() {
                view_move.update(cx, |this, cx| {
                    if let Some(state) = get_view_state_mut(this) {
                        state.is_selecting_input = false;
                        cx.notify();
                    }
                });
                return;
            }
            let idx = hit_test_input_pos(
                event.position,
                bounds,
                &text_move,
                scroll_y,
                scroll_x,
                &shaped_move,
            );
            view_move.update(cx, |this, cx| {
                let Some(state) = get_view_state_mut(this) else {
                    return;
                };
                let idx = clamp_char_boundary(&state.input_text, idx);
                match state.input_selection_mode {
                    InputSelectionMode::Char => {
                        if state.selection_anchor.is_none() {
                            let cur = clamp_char_boundary(&state.input_text, state.cursor_pos);
                            state.selection_anchor = Some(cur);
                        }
                        state.cursor_pos = idx;
                    }
                    InputSelectionMode::Word {
                        base_start,
                        base_end,
                    } => {
                        let base_start = clamp_char_boundary(&state.input_text, base_start);
                        let base_end = clamp_char_boundary(&state.input_text, base_end);
                        let line_start = state.input_text[..idx].rfind('\n').map_or(0, |i| i + 1);
                        let line_end = state.input_text[idx..]
                            .find('\n')
                            .map_or(state.input_text.len(), |i| idx + i);
                        let rel = word_range_at(
                            &state.input_text[line_start..line_end],
                            idx - line_start,
                        );
                        let w_start = line_start + rel.start;
                        let w_end = line_start + rel.end;
                        if idx < base_start {
                            state.selection_anchor = Some(base_end);
                            state.cursor_pos = w_start;
                        } else {
                            state.selection_anchor = Some(base_start);
                            state.cursor_pos = w_end.max(base_end);
                        }
                    }
                    InputSelectionMode::Line {
                        base_start,
                        base_end,
                    } => {
                        let base_start = clamp_char_boundary(&state.input_text, base_start);
                        let base_end = clamp_char_boundary(&state.input_text, base_end);
                        let line_start = state.input_text[..idx].rfind('\n').map_or(0, |i| i + 1);
                        let line_end = state.input_text[idx..]
                            .find('\n')
                            .map_or(state.input_text.len(), |i| idx + i);
                        if idx < base_start {
                            state.selection_anchor = Some(base_end);
                            state.cursor_pos = line_start;
                        } else {
                            state.selection_anchor = Some(base_start);
                            state.cursor_pos = line_end.max(base_end);
                        }
                    }
                }
                state.goal_col = None;
                cx.notify();
                cx.stop_propagation();
            });
        });

        // Mouse up: end drag
        let view_up = self.view.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _window, cx| {
            if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                view_up.update(cx, |this, cx| {
                    if let Some(state) = get_view_state_mut(this)
                        && state.is_selecting_input
                    {
                        state.is_selecting_input = false;
                        cx.notify();
                    }
                });
            }
        });

        // Paint clipped input lines, selection, placeholder, and caret
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            if input_text.is_empty() {
                if !self.placeholder.is_empty() {
                    let run = TextRun {
                        len: self.placeholder.len(),
                        font: term_font.clone(),
                        color: theme.gutter_foreground.into(),
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    };
                    let ph_shaped = window.text_system().shape_line(
                        SharedString::from(self.placeholder.clone()),
                        px(12.0),
                        &[run],
                        None,
                    );
                    let _ = ph_shaped.paint(
                        bounds.origin,
                        px(INPUT_LINE_H),
                        TextAlign::Left,
                        None,
                        window,
                        cx,
                    );
                }
                if self.is_focused {
                    window.paint_quad(fill(
                        Bounds::new(
                            point(bounds.origin.x, bounds.origin.y + px(2.0)),
                            size(px(1.5), px(14.0)),
                        ),
                        theme.accent,
                    ));
                }
                return;
            }

            let scroll_x_px = px(scroll_x);
            for (line_idx, (&(line_start, line_end), shaped)) in
                offsets.iter().zip(shaped_lines.iter()).enumerate()
            {
                let y = bounds.origin.y + px(line_idx as f32 * INPUT_LINE_H - scroll_y);
                if y + px(INPUT_LINE_H) < bounds.origin.y
                    || y > bounds.origin.y + bounds.size.height
                {
                    continue;
                }
                let text_x = bounds.origin.x - scroll_x_px;

                if let Some((sel_s, sel_e)) = sel_range
                    && sel_e >= line_start
                    && sel_s <= line_end
                {
                    let from = sel_s.saturating_sub(line_start).min(line_end - line_start);
                    let to = sel_e.saturating_sub(line_start).min(line_end - line_start);
                    let x1 = shaped.x_for_index(from);
                    let mut x2 = shaped.x_for_index(to);
                    if sel_e > line_end {
                        x2 += px(6.0);
                    }
                    if x2 > x1 {
                        window.paint_quad(fill(
                            Bounds::new(point(text_x + x1, y), size(x2 - x1, px(INPUT_LINE_H))),
                            theme.selection_background,
                        ));
                    }
                }

                let _ = shaped.paint(
                    point(text_x, y),
                    px(INPUT_LINE_H),
                    TextAlign::Left,
                    None,
                    window,
                    cx,
                );

                if self.is_focused && cursor_pos >= line_start && cursor_pos <= line_end {
                    let cx_px = shaped.x_for_index(cursor_pos - line_start);
                    window.paint_quad(fill(
                        Bounds::new(point(text_x + cx_px, y + px(2.0)), size(px(1.5), px(14.0))),
                        theme.accent,
                    ));
                }
            }
        });
    }
}
