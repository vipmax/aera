//! `MultiBuffer` block terminal view and floating command input bar.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    App, Bounds, ClipboardItem, ContentMask, Context, CursorStyle, DispatchPhase, Element, Entity,
    FocusHandle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, InspectorElementId,
    InteractiveElement, IntoElement, KeyDownEvent, LayoutId, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollDelta, ScrollEvent,
    ScrollHandle, ShapedLine, SharedString, StatefulInteractiveElement as _, Styled, Svg,
    TextAlign, TextRun, Window, div, fill, point, prelude::FluentBuilder as _, px, size, svg,
};

const ICON_CHEVRON_RIGHT: &[u8] = include_bytes!("../../assets/icons/chevron_right.svg");
const ICON_FOLDER: &[u8] = include_bytes!("../../assets/icons/folder.svg");

fn icon_svg(bytes: &'static [u8], size: f32, color: gpui::Rgba) -> Svg {
    svg()
        .data(bytes)
        .size(aera_ui::icon_px(size))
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
use crate::completion::{CompletionItem, CompletionResult, complete_at};

/// Origin of currently displayed completion items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionSource {
    Local,
    Native,
}

/// In-flight `OSC 9280` native shell completion request awaiting PTY response.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingNativeCompletion {
    pub request_id: u64,
    pub input_snapshot: String,
    pub cursor_pos: usize,
}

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
    SelectAll,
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

/// State for the `MultiBuffer` block terminal and its floating input bar.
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
    pub suggestion_replace_to: usize,
    pub suggestion_source: Option<CompletionSource>,
    pub selected_suggestion: usize,
    pub suggestions_visible: bool,
    pub user_navigated_suggestions: bool,
    pub suggestion_scroll_handle: ScrollHandle,
    pub pending_native_completion: Option<PendingNativeCompletion>,
    pub tab_queried_for: Option<(String, usize)>,
    pub last_block_count: usize,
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
            self.cached_subfolders.clear();
        }
    }

    pub(crate) fn list_subfolders(cwd: &Path) -> Vec<PathBuf> {
        let mut subs = Vec::new();
        if let Ok(entries) = std::fs::read_dir(cwd) {
            for entry in entries.filter_map(Result::ok) {
                if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                    subs.push(entry.path());
                }
            }
        }
        subs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        subs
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
        self.pending_native_completion = None;
        self.tab_queried_for = None;
        if !self.suggestions_visible {
            return;
        }
        let cursor = self.cursor_pos.min(self.input_text.len());
        if session.is_process_running || self.input_text[..cursor].trim().is_empty() {
            self.hide_completions();
            return;
        }
        let result = complete_at(
            &self.input_text,
            cursor,
            &session.current_directory,
            &session.command_history,
            session.shell_kind(),
        );
        if result.items.is_empty() {
            self.hide_completions();
        } else {
            self.suggestions = result.items;
            self.suggestion_replace_from = result.replace_from;
            self.suggestion_replace_to = result.replace_to;
            self.suggestion_source = Some(CompletionSource::Local);
            self.selected_suggestion = 0;
            self.user_navigated_suggestions = false;
            self.suggestions_visible = true;
            self.suggestion_scroll_handle.scroll_to_item(0);
        }
    }

    pub fn hide_completions(&mut self) {
        self.suggestions_visible = false;
        self.suggestions.clear();
        self.suggestion_source = None;
        self.selected_suggestion = 0;
        self.user_navigated_suggestions = false;
        self.suggestion_scroll_handle.scroll_to_item(0);
    }

    fn splice_completion_text(&mut self, from: usize, to: usize, replacement: &str) {
        let to = to.min(self.input_text.len());
        let from = from.min(to);
        self.push_undo();
        self.input_text.replace_range(from..to, replacement);
        self.cursor_pos = from + replacement.len();
        self.selection_anchor = None;
        self.goal_col = None;
        self.ensure_input_cursor_visible = true;
    }

    pub fn apply_completion_result(&mut self, result: CompletionResult, source: CompletionSource) {
        if result.items.is_empty() {
            self.hide_completions();
            return;
        }
        if result.items.len() == 1 {
            self.splice_completion_text(
                result.replace_from,
                result.replace_to,
                &result.items[0].insert_text,
            );
            self.tab_queried_for = None;
            self.hide_completions();
            return;
        }

        let mut replace_to = result.replace_to.min(self.input_text.len());
        let replace_from = result.replace_from.min(replace_to);
        if let Some(lcp) = result.longest_common_prefix.as_deref() {
            let current = &self.input_text[replace_from..replace_to];
            if lcp.len() > current.len() && lcp != current {
                self.splice_completion_text(replace_from, replace_to, lcp);
                replace_to = self.cursor_pos;
            }
        }

        self.suggestions = result.items;
        self.suggestion_replace_from = replace_from;
        self.suggestion_replace_to = replace_to;
        self.suggestion_source = Some(source);
        self.selected_suggestion = 0;
        self.user_navigated_suggestions = false;
        self.suggestions_visible = true;
        self.tab_queried_for = Some((self.input_text.clone(), self.cursor_pos));
    }

    pub fn perform_local_tab_completion(&mut self, session: &BlockTerminalSession) {
        let cursor = self.cursor_pos.min(self.input_text.len());
        let result = complete_at(
            &self.input_text,
            cursor,
            &session.current_directory,
            &session.command_history,
            session.shell_kind(),
        );
        self.apply_completion_result(result, CompletionSource::Local);
    }

    pub fn handle_tab(&mut self, session: &mut BlockTerminalSession) -> Option<u64> {
        let cursor = self.cursor_pos.min(self.input_text.len());
        let same_tab_pos = self
            .tab_queried_for
            .as_ref()
            .is_some_and(|(t, c)| t == &self.input_text && *c == cursor);

        if self.suggestions_visible
            && (self.user_navigated_suggestions || self.suggestions.len() == 1 || same_tab_pos)
        {
            self.apply_selected_completion();
            return None;
        }

        if session.is_shell_ready
            && !session.is_process_running
            && session.shell_kind().supports_native_completion()
            && let Some(req_id) = session.request_native_completions(&self.input_text[..cursor])
        {
            self.pending_native_completion = Some(PendingNativeCompletion {
                request_id: req_id,
                input_snapshot: self.input_text.clone(),
                cursor_pos: cursor,
            });
            return Some(req_id);
        }

        self.perform_local_tab_completion(session);
        None
    }

    pub fn apply_selected_completion(&mut self) -> bool {
        let Some(item) = self.suggestions.get(self.selected_suggestion).cloned() else {
            return false;
        };
        self.splice_completion_text(
            self.suggestion_replace_from,
            self.suggestion_replace_to,
            &item.insert_text,
        );
        self.tab_queried_for = None;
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

        if mods.control && !mods.shift && ks.key.eq_ignore_ascii_case("c") {
            #[cfg(not(target_os = "macos"))]
            if !session.is_process_running
                && let Some(selected) = self
                    .selected_input_text()
                    .or_else(|| self.scroll_state.selected_text(&session.blocks))
            {
                cx.write_clipboard(
                    gpui::ClipboardKind::Standard,
                    ClipboardItem::new_string(selected),
                );
                return true;
            }
            if session.is_process_running {
                session.cancel_running();
            } else if !self.input_text.is_empty() {
                self.push_undo();
                self.input_text.clear();
                self.cursor_pos = 0;
                self.selection_anchor = None;
                self.goal_col = None;
                self.pending_native_completion = None;
                self.tab_queried_for = None;
                self.hide_completions();
            }
            return true;
        }

        if aera_ui::is_primary_modifier(mods) {
            match ks.key.as_str() {
                "z" => {
                    let changed = if mods.shift { self.redo() } else { self.undo() };
                    if changed {
                        self.refresh_completions(session);
                    }
                    return true;
                }
                #[cfg(not(target_os = "macos"))]
                "y" => {
                    if self.redo() {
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
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(selected),
                        );
                        self.push_undo();
                        self.delete_selection();
                        self.refresh_completions(session);
                    }
                    return true;
                }
                "v" => {
                    if let Some(item) = cx.read_clipboard(gpui::ClipboardKind::Standard)
                        && let Some(text) = item.text()
                    {
                        self.insert_str(&text);
                        self.refresh_completions(session);
                    }
                    return true;
                }
                "c" => {
                    if let Some(selected) = self.selected_input_text() {
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(selected),
                        );
                    } else if let Some(selected) = self.scroll_state.selected_text(&session.blocks)
                    {
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(selected),
                        );
                    } else if !self.input_text.is_empty() {
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(self.input_text.clone()),
                        );
                    }
                    return true;
                }
                "f" if !mods.shift && !mods.alt => {
                    self.open_search(session);
                    return true;
                }
                "k" => {
                    session.clear();
                    self.scroll_state.reset_scroll();
                    return true;
                }
                "left" => {
                    #[cfg(target_os = "macos")]
                    let target = self.line_start_at(self.cursor_pos);
                    #[cfg(not(target_os = "macos"))]
                    let target = self.prev_word_boundary(self.cursor_pos);
                    self.move_cursor_to(target, mods.shift, true);
                    return true;
                }
                "right" => {
                    #[cfg(target_os = "macos")]
                    let target = self.line_end_at(self.cursor_pos);
                    #[cfg(not(target_os = "macos"))]
                    let target = self.next_word_boundary(self.cursor_pos);
                    self.move_cursor_to(target, mods.shift, true);
                    return true;
                }
                #[cfg(target_os = "macos")]
                "up" => {
                    self.move_cursor_to(0, mods.shift, true);
                    return true;
                }
                #[cfg(target_os = "macos")]
                "down" => {
                    self.move_cursor_to(self.input_text.len(), mods.shift, true);
                    return true;
                }
                "backspace" => {
                    self.delete_backward_primary(session);
                    return true;
                }
                "delete" => {
                    self.delete_forward_primary(session);
                    return true;
                }
                _ => return false,
            }
        }

        #[cfg(target_os = "macos")]
        if mods.control && !mods.platform && !mods.alt {
            match ks.key.as_str() {
                "a" => {
                    let target = self.line_start_at(self.cursor_pos);
                    self.move_cursor_to(target, mods.shift, true);
                    return true;
                }
                "e" => {
                    let target = self.line_end_at(self.cursor_pos);
                    self.move_cursor_to(target, mods.shift, true);
                    return true;
                }
                "b" => {
                    let target = self.prev_char_boundary(self.cursor_pos);
                    self.move_cursor_to(target, mods.shift, true);
                    return true;
                }
                "f" => {
                    let target = self.next_char_boundary(self.cursor_pos);
                    self.move_cursor_to(target, mods.shift, true);
                    return true;
                }
                "p" => {
                    self.step_up_or_history(mods.shift, session);
                    return true;
                }
                "n" => {
                    self.step_down_or_history(mods.shift, session);
                    return true;
                }
                "k" => {
                    self.delete_to_line_end(session);
                    return true;
                }
                "u" => {
                    self.delete_to_line_start(session);
                    return true;
                }
                "w" => {
                    self.delete_backward_word(session);
                    return true;
                }
                "d" => {
                    self.delete_forward_char(session);
                    return true;
                }
                "h" => {
                    self.delete_backward_char(session);
                    return true;
                }
                "l" => {
                    session.clear();
                    self.scroll_state.reset_scroll();
                    return true;
                }
                _ => {}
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
                self.pending_native_completion = None;
                self.tab_queried_for = None;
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
                self.handle_tab(session);
                return true;
            }
            "escape" => {
                self.pending_native_completion = None;
                self.tab_queried_for = None;
                if self.folder_menu_open {
                    self.folder_menu_open = false;
                    self.folder_submenu = None;
                    return true;
                }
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
                self.step_up_or_history(mods.shift, session);
                return true;
            }
            "down" => {
                self.step_down_or_history(mods.shift, session);
                return true;
            }
            "backspace" => {
                if mods.alt {
                    self.delete_backward_word(session);
                } else {
                    self.delete_backward_char(session);
                }
                return true;
            }
            "delete" => {
                if mods.alt {
                    self.delete_forward_word(session);
                } else {
                    self.delete_forward_char(session);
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
                self.pending_native_completion = None;
                self.tab_queried_for = None;
                self.hide_completions();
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

    pub(crate) fn refresh_search_and_scroll(&mut self, session: &BlockTerminalSession) {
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

    pub fn input_selection_range(&self) -> Option<(usize, usize)> {
        let anchor = self.selection_anchor?.min(self.input_text.len());
        let head = self.cursor_pos.min(self.input_text.len());
        match anchor.cmp(&head) {
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Less => Some((anchor, head)),
            std::cmp::Ordering::Greater => Some((head, anchor)),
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

    fn delete_backward_to(&mut self, target: usize, session: &BlockTerminalSession) {
        if self.input_selection_range().is_some() {
            self.push_undo();
            self.delete_selection();
            self.refresh_completions(session);
        } else if target < self.cursor_pos {
            self.push_undo();
            self.input_text.drain(target..self.cursor_pos);
            self.cursor_pos = target;
            self.goal_col = None;
            self.refresh_completions(session);
        }
    }

    fn delete_forward_to(&mut self, target: usize, session: &BlockTerminalSession) {
        if self.input_selection_range().is_some() {
            self.push_undo();
            self.delete_selection();
            self.refresh_completions(session);
        } else if target > self.cursor_pos {
            self.push_undo();
            self.input_text.drain(self.cursor_pos..target);
            self.goal_col = None;
            self.refresh_completions(session);
        }
    }

    fn delete_backward_char(&mut self, session: &BlockTerminalSession) {
        let prev = self.prev_char_boundary(self.cursor_pos);
        self.delete_backward_to(prev, session);
    }

    fn delete_backward_word(&mut self, session: &BlockTerminalSession) {
        let prev = self.prev_word_boundary(self.cursor_pos);
        self.delete_backward_to(prev, session);
    }

    #[cfg(target_os = "macos")]
    fn delete_to_line_start(&mut self, session: &BlockTerminalSession) {
        let start = self.line_start_at(self.cursor_pos);
        let target = if start < self.cursor_pos {
            start
        } else {
            self.prev_char_boundary(self.cursor_pos)
        };
        self.delete_backward_to(target, session);
    }

    fn delete_backward_primary(&mut self, session: &BlockTerminalSession) {
        #[cfg(target_os = "macos")]
        self.delete_to_line_start(session);
        #[cfg(not(target_os = "macos"))]
        self.delete_backward_word(session);
    }

    fn delete_forward_char(&mut self, session: &BlockTerminalSession) {
        let next = self.next_char_boundary(self.cursor_pos);
        self.delete_forward_to(next, session);
    }

    fn delete_forward_word(&mut self, session: &BlockTerminalSession) {
        let next = self.next_word_boundary(self.cursor_pos);
        self.delete_forward_to(next, session);
    }

    #[cfg(target_os = "macos")]
    fn delete_to_line_end(&mut self, session: &BlockTerminalSession) {
        let end = self.line_end_at(self.cursor_pos);
        let target = if end > self.cursor_pos {
            end
        } else {
            self.next_char_boundary(self.cursor_pos)
        };
        self.delete_forward_to(target, session);
    }

    fn delete_forward_primary(&mut self, session: &BlockTerminalSession) {
        #[cfg(target_os = "macos")]
        self.delete_to_line_end(session);
        #[cfg(not(target_os = "macos"))]
        self.delete_forward_word(session);
    }

    fn step_up_or_history(&mut self, extend_selection: bool, session: &BlockTerminalSession) {
        if self.suggestions_visible && !self.suggestions.is_empty() {
            self.user_navigated_suggestions = true;
            self.selected_suggestion = if self.selected_suggestion == 0 {
                self.suggestions.len() - 1
            } else {
                self.selected_suggestion - 1
            };
            self.suggestion_scroll_handle
                .scroll_to_item(self.selected_suggestion);
            return;
        }
        if self.move_cursor_vertical(-1, extend_selection) {
            return;
        }
        if !extend_selection {
            self.navigate_history_up(&session.command_history);
        }
    }

    fn step_down_or_history(&mut self, extend_selection: bool, session: &BlockTerminalSession) {
        if self.suggestions_visible && !self.suggestions.is_empty() {
            self.user_navigated_suggestions = true;
            self.selected_suggestion = (self.selected_suggestion + 1) % self.suggestions.len();
            self.suggestion_scroll_handle
                .scroll_to_item(self.selected_suggestion);
            return;
        }
        if self.move_cursor_vertical(1, extend_selection) {
            return;
        }
        if !extend_selection {
            self.navigate_history_down(&session.command_history);
        }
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
        self.input_text.clone_from(&history[next_idx]);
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
            self.input_text.clone_from(&history[next_idx]);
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

const MAX_VISIBLE_SUGGESTIONS: u8 = 5;
const SUGGESTION_ROW_HEIGHT: f32 = 24.0;
const SUGGESTION_ROW_GAP: f32 = 2.0;

/// Renders the `MultiBuffer` block terminal body + floating bottom input bar.
#[allow(clippy::too_many_arguments)]
pub fn render_block_terminal<V: 'static>(
    tab_id: u64,
    session: &BlockTerminalSession,
    state: &BlockViewState,
    theme: TerminalTheme,
    input_focus: &FocusHandle,
    is_input_focused: bool,
    search_input: &gpui::Entity<aera_ui::TextInput>,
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
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        on_search_action(this, SearchAction::FocusSearch, window, cx);
                    }),
                )
                .capture_action(cx.listener(
                    move |this, _: &aera_ui::text_input::Submit, window, cx| {
                        on_search_action(this, SearchAction::Next, window, cx);
                        cx.stop_propagation();
                    },
                ))
                .capture_action(cx.listener(
                    move |this, _: &aera_ui::text_input::Newline, window, cx| {
                        on_search_action(this, SearchAction::Prev, window, cx);
                        cx.stop_propagation();
                    },
                ))
                .capture_action(cx.listener(
                    move |this, _: &aera_ui::text_input::Up, window, cx| {
                        on_search_action(this, SearchAction::Prev, window, cx);
                        cx.stop_propagation();
                    },
                ))
                .capture_action(cx.listener(
                    move |this, _: &aera_ui::text_input::Down, window, cx| {
                        on_search_action(this, SearchAction::Next, window, cx);
                        cx.stop_propagation();
                    },
                ))
                .capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                    let ks = &ev.keystroke;
                    let no_non_shift =
                        !ks.modifiers.platform && !ks.modifiers.control && !ks.modifiers.alt;
                    let no_mods = no_non_shift && !ks.modifiers.shift;
                    if no_mods && ks.key == "escape" {
                        on_search_action(this, SearchAction::Close, window, cx);
                        cx.stop_propagation();
                    } else if no_non_shift && ks.key == "enter" {
                        let action = if ks.modifiers.shift {
                            SearchAction::Prev
                        } else {
                            SearchAction::Next
                        };
                        on_search_action(this, action, window, cx);
                        cx.stop_propagation();
                    } else if no_mods && ks.key == "up" {
                        on_search_action(this, SearchAction::Prev, window, cx);
                        cx.stop_propagation();
                    } else if no_mods && ks.key == "down" {
                        on_search_action(this, SearchAction::Next, window, cx);
                        cx.stop_propagation();
                    } else if aera_ui::is_primary_modifier_only(&ks.modifiers) && ks.key == "f" {
                        on_search_action(this, SearchAction::SelectAll, window, cx);
                        cx.stop_propagation();
                    } else if (aera_ui::is_primary_modifier(&ks.modifiers)
                        && !ks.modifiers.alt
                        && ks.key == "g")
                        || (no_non_shift && ks.key == "f3")
                    {
                        let action = if ks.modifiers.shift {
                            SearchAction::Prev
                        } else {
                            SearchAction::Next
                        };
                        on_search_action(this, action, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(div().w(px(160.0)).min_w_0().child(search_input.clone()))
                .child(
                    div()
                        .w(px(56.0))
                        .flex_shrink_0()
                        .flex()
                        .justify_end()
                        .font_family("Menlo")
                        .text_size(aera_ui::rem_px(10.5))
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
                        .text_size(aera_ui::rem_px(11.0))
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
                        .text_size(aera_ui::rem_px(11.0))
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
                        .text_size(aera_ui::rem_px(11.0))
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

    let suggestions_card = if state.suggestions_visible && !state.suggestions.is_empty() {
        let has_scroll = state.suggestions.len() > usize::from(MAX_VISIBLE_SUGGESTIONS);
        let max_list_h = f32::from(MAX_VISIBLE_SUGGESTIONS) * SUGGESTION_ROW_HEIGHT
            + f32::from(MAX_VISIBLE_SUGGESTIONS.saturating_sub(1)) * SUGGESTION_ROW_GAP;
        let mut list = div()
            .id(("term-suggestions-scroll", tab_id))
            .w_full()
            .max_h(px(max_list_h))
            .overflow_y_scroll()
            .track_scroll(&state.suggestion_scroll_handle)
            .flex()
            .flex_col()
            .gap(px(SUGGESTION_ROW_GAP));

        for (idx, item) in state.suggestions.iter().enumerate() {
            let is_selected = idx == state.selected_suggestion;
            let row_bg = if is_selected {
                theme.accent.alpha(0.18)
            } else {
                gpui::transparent_black().into()
            };
            list = list.child(
                div()
                    .id(("term-sug", idx))
                    .w_full()
                    .h(px(SUGGESTION_ROW_HEIGHT))
                    .flex_shrink_0()
                    .pl(px(6.0))
                    .pr(px(if has_scroll { 12.0 } else { 6.0 }))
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
                            cx.stop_propagation();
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
                                    .text_size(aera_ui::rem_px(9.5))
                                    .text_color(theme.gutter_foreground)
                                    .child(item.kind.badge()),
                            )
                            .child(
                                div()
                                    .font_family("Menlo")
                                    .text_size(aera_ui::rem_px(11.5))
                                    .text_color(theme.foreground)
                                    .truncate()
                                    .child(item.label.clone()),
                            ),
                    )
                    .when_some(item.detail.clone(), |el, detail| {
                        el.child(
                            div()
                                .text_size(aera_ui::rem_px(10.0))
                                .text_color(theme.gutter_foreground)
                                .truncate()
                                .child(detail),
                        )
                    }),
            );
        }

        let card = div()
            .id(("term-suggestions-card", tab_id))
            .absolute()
            .bottom(px(2.0))
            .left(px(10.0))
            .w(px(280.0))
            .max_w_full()
            .rounded(px(7.0))
            .bg(theme.header_background)
            .border_1()
            .border_color(theme.header_border)
            .shadow_md()
            .p(px(4.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .relative()
                    .w_full()
                    .child(list)
                    .when(has_scroll, |el| {
                        el.child(
                            aera_ui::OverlayScrollbar::scroll(
                                ("term-suggestions-sb", tab_id),
                                state.suggestion_scroll_handle.clone(),
                                theme.gutter_foreground.alpha(0.35).into(),
                            )
                            .inset_right(2.0)
                            .inset_vertical(4.0),
                        )
                    }),
            );
        Some(card)
    } else {
        None
    };

    let blocks_area = if session.blocks.is_empty() {
        div()
            .relative()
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
            .when_some(suggestions_card, gpui::ParentElement::child)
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
            .when_some(suggestions_card, gpui::ParentElement::child)
            .into_any_element()
    };

    let folder = folder_display_name(&session.current_directory);
    let placeholder = if session.is_process_running {
        "Send stdin to running process..."
    } else {
        ""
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
            .text_size(aera_ui::rem_px(10.5))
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
                    .text_size(aera_ui::rem_px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground.alpha(0.85))
                    .child(folder),
            )
            .into_any_element()
    };
    let _ = (on_submit, on_switch_interactive);

    let focus_for_click = input_focus.clone();
    let prompt_scale =
        (state.scroll_state.font_size / crate::block_element::FONT_SIZE).clamp(0.6, 2.5);
    let input_bar = div().w_full().px(px(10.0)).pb(px(8.0)).pt(px(4.0)).child(
        div()
            .id(("term-input-bar", tab_id))
            .w_full()
            .min_h(aera_ui::rem_px(30.0))
            .px(px(10.0))
            .py(px(5.0))
            .rounded(px(7.0))
            .flex()
            .when(is_multiline, gpui::Styled::items_start)
            .when(!is_multiline, gpui::Styled::items_center)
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
                    .w(px(8.0 * prompt_scale))
                    .h(px(18.0 * prompt_scale))
                    .flex_shrink_0()
                    .child(
                        gpui::canvas(
                            |_, _, _| {},
                            move |bounds, (), window, _| {
                                let center = bounds.center();
                                let mut builder =
                                    gpui::PathBuilder::stroke(px(1.75 * prompt_scale.min(1.5)));
                                builder.move_to(point(
                                    center.x - px(2.0 * prompt_scale),
                                    center.y - px(4.0 * prompt_scale),
                                ));
                                builder.line_to(point(center.x + px(2.0 * prompt_scale), center.y));
                                builder.line_to(point(
                                    center.x - px(2.0 * prompt_scale),
                                    center.y + px(4.0 * prompt_scale),
                                ));
                                if let Ok(path) = builder.build() {
                                    window.paint_path(path, gpui::Hsla::from(theme.accent));
                                }
                            },
                        )
                        .size_full(),
                    ),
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
            el.capture_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                let ks = &ev.keystroke;
                if ks.key == "escape"
                    && !ks.modifiers.platform
                    && !ks.modifiers.control
                    && !ks.modifiers.alt
                    && !ks.modifiers.shift
                {
                    cx.stop_propagation();
                    on_folder_action(this, FolderMenuAction::CloseMenu, window, cx);
                }
            }))
            .on_mouse_down(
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

mod folder_menu;
mod input_element;

use folder_menu::render_folder_menu;
use input_element::TerminalInputElement;
