//! Multi-tab `TerminalPanel` GPUI entity with `MultiBuffer` and Interactive modes.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use aera_ui::{SubmitPrompt, TextInput};
use gpui::{
    AnyElement, AppContext as _, ClipboardItem, Context, CursorStyle, FocusHandle, Focusable,
    FontWeight, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Render, ScrollEvent, SharedString, Styled, Svg,
    Window, div, prelude::FluentBuilder as _, px, svg,
};

const ICON_TERMINAL: &[u8] = include_bytes!("../../assets/icons/terminal.svg");
const ICON_COLLAPSE_ALL: &[u8] = include_bytes!("../../assets/icons/collapse_all.svg");
const ICON_PLUS: &[u8] = include_bytes!("../../assets/icons/plus.svg");
const ICON_REFRESH: &[u8] = include_bytes!("../../assets/icons/refresh.svg");
const ICON_CLOSE: &[u8] = include_bytes!("../../assets/icons/close.svg");

fn icon_svg(bytes: &'static [u8], size: f32, color: gpui::Rgba) -> Svg {
    svg()
        .data(bytes)
        .size(aera_ui::icon_px(size))
        .flex_shrink_0()
        .text_color(color)
}

use crate::block_element::TerminalInlineQuoteSlot;
use crate::block_session::{BlockTerminalSession, folder_display_name};
use crate::block_view::{BlockViewState, FolderMenuAction, SearchAction, render_block_terminal};
use crate::color::TerminalTheme;
use crate::interactive_view::{
    InteractiveState, copy_selection_to_clipboard, paste_from_clipboard,
    render_interactive_terminal,
};
use crate::pty::{
    InteractivePtyBackend, PtyEvent, PtySession, RemotePtyConnector, TerminalCommandSpec,
};
use crate::screen::{MouseTrackingMode, TerminalScreen};
use crate::vt_input::{TermMouseButton, TermMouseEventType, encode_key_event, encode_mouse_event};

static NEXT_TAB_ID: AtomicU64 = AtomicU64::new(1);

fn next_tab_id() -> u64 {
    NEXT_TAB_ID.fetch_add(1, Ordering::Relaxed)
}

/// Events emitted by [`TerminalPanel`] for external integrations such as inline agent quoting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalPanelEvent {
    InlineQuoteRequested {
        tab_id: u64,
        start_block_id: u64,
        start_line_idx: usize,
        start_col: usize,
        end_block_id: u64,
        end_line_idx: usize,
        end_col: usize,
        command: String,
        working_directory: String,
        selected_text: String,
        context_text: String,
        initial_char: String,
    },
    InlineQuoteSlotsRemoved(Vec<u64>),
}

impl gpui::EventEmitter<TerminalPanelEvent> for TerminalPanel {}

/// Terminal display mode: collapsible command `MultiBuffer` or classic Interactive PTY.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalDisplayMode {
    MultiBuffer,
    Interactive,
}

/// Descriptor of an existing remote daemon PTY to adopt into [`TerminalPanel`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemotePtyAdoptSpec {
    pub pty_id: String,
    pub title: Option<String>,
}

/// Configurable defaults for [`TerminalPanel`].
#[derive(Clone, Debug)]
pub struct TerminalOptions {
    pub default_display_mode: TerminalDisplayMode,
    pub font_size: f32,
    pub font_weight: FontWeight,
    pub shell: Option<String>,
    pub command_override: Option<TerminalCommandSpec>,
    pub remote_pty_connector: Option<Arc<dyn RemotePtyConnector>>,
    /// When `true`, the initial tab is created in Interactive mode without spawning a PTY
    /// immediately, waiting for [`TerminalPanel::sync_adopted_remote_ptys`] to either attach
    /// to existing daemon PTYs or spawn a fresh one.
    pub defer_initial_remote_spawn: bool,
    pub display_cwd: Option<String>,
}

impl PartialEq for TerminalOptions {
    fn eq(&self, other: &Self) -> bool {
        let same_connector = match (&self.remote_pty_connector, &other.remote_pty_connector) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        self.default_display_mode == other.default_display_mode
            && self.font_size == other.font_size
            && self.font_weight == other.font_weight
            && self.shell == other.shell
            && self.command_override == other.command_override
            && same_connector
            && self.defer_initial_remote_spawn == other.defer_initial_remote_spawn
            && self.display_cwd == other.display_cwd
    }
}

impl TerminalOptions {
    #[must_use]
    pub fn is_remote(&self) -> bool {
        self.remote_pty_connector.is_some()
            || self.command_override.is_some()
            || self.defer_initial_remote_spawn
    }
}

impl Default for TerminalOptions {
    fn default() -> Self {
        Self {
            default_display_mode: TerminalDisplayMode::MultiBuffer,
            font_size: 12.0,
            font_weight: FontWeight::NORMAL,
            shell: None,
            command_override: None,
            remote_pty_connector: None,
            defer_initial_remote_spawn: false,
            display_cwd: None,
        }
    }
}

mod tab;
pub use tab::TerminalTab;

/// Multi-tab GPUI Terminal panel entity.
pub struct TerminalPanel {
    pub tabs: Vec<TerminalTab>,
    pub active_tab_id: u64,
    pub working_dir: PathBuf,
    pub theme: TerminalTheme,
    pub options: TerminalOptions,
    spawn_pty: bool,
    pub focus_handle: FocusHandle,
    pub inline_quote_enabled: bool,
    pub pending_inline_focus: Option<FocusHandle>,
    pub(crate) renaming_tab_id: Option<u64>,
    pub(crate) rename_input: gpui::Entity<TextInput>,
    #[expect(dead_code, reason = "kept alive for tab rename submit subscription")]
    rename_sub: gpui::Subscription,
    rename_focus_sub: Option<gpui::Subscription>,
}

impl std::fmt::Debug for TerminalPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalPanel")
            .field("tabs", &self.tabs.len())
            .field("active_tab_id", &self.active_tab_id)
            .finish_non_exhaustive()
    }
}

impl TerminalPanel {
    pub fn new(working_dir: PathBuf, theme: TerminalTheme, cx: &mut Context<Self>) -> Self {
        Self::new_with_options(working_dir, theme, TerminalOptions::default(), cx)
    }

    pub fn new_with_options(
        working_dir: PathBuf,
        theme: TerminalTheme,
        options: TerminalOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_options_inner(working_dir, theme, options, true, cx)
    }

    #[doc(hidden)]
    pub fn new_headless_with_options(
        working_dir: PathBuf,
        theme: TerminalTheme,
        options: TerminalOptions,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_options_inner(working_dir, theme, options, false, cx)
    }

    #[cfg(test)]
    pub(crate) fn new_headless(
        working_dir: PathBuf,
        theme: TerminalTheme,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_headless_with_options(working_dir, theme, TerminalOptions::default(), cx)
    }

    fn new_with_options_inner(
        working_dir: PathBuf,
        theme: TerminalTheme,
        options: TerminalOptions,
        spawn_pty: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let initial_tab = if spawn_pty {
            TerminalTab::new_with_options(working_dir.clone(), &options, cx)
        } else {
            TerminalTab::new_headless(working_dir.clone(), &options, cx)
        };
        let active_tab_id = initial_tab.id;
        let rename_input = cx.new(|cx| TextInput::new("", cx).with_compact(true));
        let rename_sub = cx.subscribe(&rename_input, |this, _, _: &SubmitPrompt, cx| {
            this.commit_rename(cx);
            if let Some(tab) = this.active_tab() {
                let focus = if tab.is_showing_interactive() {
                    tab.interactive_focus.clone()
                } else {
                    tab.input_focus.clone()
                };
                this.pending_inline_focus = Some(focus);
                cx.notify();
            }
        });
        Self {
            tabs: vec![initial_tab],
            active_tab_id,
            working_dir,
            theme,
            options,
            spawn_pty,
            focus_handle: cx.focus_handle(),
            inline_quote_enabled: false,
            pending_inline_focus: None,
            renaming_tab_id: None,
            rename_input,
            rename_sub,
            rename_focus_sub: None,
        }
    }

    pub fn with_inline_quote_enabled(mut self, enabled: bool) -> Self {
        self.inline_quote_enabled = enabled;
        self
    }

    pub fn set_inline_quote_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if self.inline_quote_enabled != enabled {
            self.inline_quote_enabled = enabled;
            cx.notify();
        }
    }

    pub fn set_pending_inline_focus(&mut self, focus: FocusHandle, cx: &mut Context<Self>) {
        self.pending_inline_focus = Some(focus);
        cx.notify();
    }

    pub fn focus_handle_for_tab(&mut self, tab_id: u64) -> FocusHandle {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
            tab.block_view_state.scroll_state.output_selection_armed = false;
            tab.input_focus.clone()
        } else {
            self.focus_handle.clone()
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn find_inline_quote_slot(
        &self,
        tab_id: u64,
        start_block_id: u64,
        start_line_idx: usize,
        start_col: usize,
        end_block_id: u64,
        end_line_idx: usize,
        end_col: usize,
    ) -> Option<u64> {
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        tab.inline_quote_slots
            .iter()
            .find(|s| {
                s.highlight.start_block_id == start_block_id
                    && s.highlight.start_line_idx == start_line_idx
                    && s.highlight.start_col == start_col
                    && s.highlight.end_block_id == end_block_id
                    && s.highlight.end_line_idx == end_line_idx
                    && s.highlight.end_col == end_col
            })
            .map(|s| s.block.id)
    }

    pub fn inline_quote_slot_height(&self, slot_id: u64) -> Option<usize> {
        self.tabs
            .iter()
            .flat_map(|t| t.inline_quote_slots.iter())
            .find(|s| s.block.id == slot_id)
            .map(|s| s.block.height_in_lines.max(1))
    }

    pub fn insert_inline_quote_slot(
        &mut self,
        slot: TerminalInlineQuoteSlot,
        cx: &mut Context<Self>,
    ) {
        let slot_id = slot.block.id;
        let tab_id = slot.block.tab_id;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        tab.block_view_state.scroll_state.clear_selection();
        if let Some(existing) = tab
            .inline_quote_slots
            .iter_mut()
            .find(|s| s.block.id == slot_id)
        {
            *existing = slot;
        } else {
            tab.inline_quote_slots.push(slot);
        }
        tab.block_view_state.scroll_state.ensure_slot_visible(
            slot_id,
            &tab.block_session.blocks,
            &tab.inline_quote_slots,
        );
        cx.notify();
    }

    pub fn set_inline_quote_height(
        &mut self,
        slot_id: u64,
        height_in_lines: usize,
        cx: &mut Context<Self>,
    ) {
        let clamped = height_in_lines.max(1);
        for tab in &mut self.tabs {
            let Some(slot) = tab
                .inline_quote_slots
                .iter_mut()
                .find(|s| s.block.id == slot_id)
            else {
                continue;
            };
            if slot.block.height_in_lines == clamped {
                return;
            }
            let grew = clamped > slot.block.height_in_lines;
            slot.block.height_in_lines = clamped;
            if grew {
                tab.block_view_state.scroll_state.ensure_slot_visible(
                    slot_id,
                    &tab.block_session.blocks,
                    &tab.inline_quote_slots,
                );
            }
            cx.notify();
            return;
        }
    }

    pub fn remove_inline_quote_slot(&mut self, slot_id: u64, cx: &mut Context<Self>) {
        let mut changed = false;
        for tab in &mut self.tabs {
            let before = tab.inline_quote_slots.len();
            tab.inline_quote_slots.retain(|s| s.block.id != slot_id);
            if tab.inline_quote_slots.len() != before {
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    fn prune_slots_if_empty(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        if tab.block_session.blocks.is_empty() && !tab.inline_quote_slots.is_empty() {
            let removed_ids: Vec<u64> = tab
                .inline_quote_slots
                .drain(..)
                .map(|s| s.block.id)
                .collect();
            cx.emit(TerminalPanelEvent::InlineQuoteSlotsRemoved(removed_ids));
        }
    }

    pub fn try_emit_inline_quote(&self, ev: &KeyDownEvent, cx: &mut Context<Self>) -> bool {
        if !self.inline_quote_enabled {
            return false;
        }
        let Some(tab) = self.active_tab() else {
            return false;
        };
        if tab.is_showing_interactive() {
            return false;
        }
        let Some((quote, initial_char)) = tab
            .block_view_state
            .try_extract_quote_request(ev, &tab.block_session)
        else {
            return false;
        };
        cx.emit(TerminalPanelEvent::InlineQuoteRequested {
            tab_id: tab.id,
            start_block_id: quote.start_block_id,
            start_line_idx: quote.start_line_idx,
            start_col: quote.start_col,
            end_block_id: quote.end_block_id,
            end_line_idx: quote.end_line_idx,
            end_col: quote.end_col,
            command: quote.command,
            working_directory: quote.working_directory,
            selected_text: quote.selected_text,
            context_text: quote.context_text,
            initial_char,
        });
        true
    }

    pub fn set_theme(&mut self, theme: TerminalTheme, cx: &mut Context<Self>) {
        self.theme = theme;
        cx.notify();
    }

    pub fn set_font_size(&mut self, font_size: f32, cx: &mut Context<Self>) {
        if !font_size.is_finite() {
            return;
        }
        let clamped = font_size.clamp(6.0, 48.0);
        self.options.font_size = clamped;
        for tab in &mut self.tabs {
            tab.interactive_state.font_size = clamped;
            if (tab.block_view_state.scroll_state.font_size - clamped).abs() > 0.01 {
                tab.block_view_state.scroll_state.font_size = clamped;
                tab.block_view_state.scroll_state.max_line_width = 0.0;
                tab.block_view_state
                    .scroll_state
                    .shape_cache
                    .borrow_mut()
                    .clear();
            }
        }
        cx.notify();
    }

    pub fn set_font_weight(&mut self, font_weight: FontWeight, cx: &mut Context<Self>) {
        if self.options.font_weight == font_weight {
            return;
        }
        self.options.font_weight = font_weight;
        for tab in &mut self.tabs {
            if tab.interactive_state.font_weight != font_weight {
                tab.interactive_state.font_weight = font_weight;
                tab.interactive_state.row_shape_cache.borrow_mut().clear();
            }
            if tab.block_view_state.scroll_state.font_weight != font_weight {
                tab.block_view_state.scroll_state.font_weight = font_weight;
                tab.block_view_state.scroll_state.max_line_width = 0.0;
                tab.block_view_state
                    .scroll_state
                    .shape_cache
                    .borrow_mut()
                    .clear();
            }
        }
        cx.notify();
    }

    pub fn set_default_display_mode(&mut self, mode: TerminalDisplayMode) {
        self.options.default_display_mode = mode;
    }

    pub fn set_shell(&mut self, shell: Option<String>) {
        for tab in &mut self.tabs {
            tab.shell_override.clone_from(&shell);
            tab.block_session.set_shell_override(shell.clone());
        }
        self.options.shell = shell;
    }

    pub fn set_working_dir(&mut self, working_dir: PathBuf) {
        for tab in &mut self.tabs {
            if !tab.block_session.is_process_running && tab.block_session.blocks.is_empty() {
                tab.block_session.change_directory(&working_dir);
            }
        }
        self.working_dir = working_dir;
    }

    pub fn set_command_override(
        &mut self,
        command_override: Option<TerminalCommandSpec>,
        display_cwd: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = self.options.command_override != command_override
            || self.options.display_cwd != display_cwd;

        let default_mode = self.options.default_display_mode;
        let working_dir = self.working_dir.clone();
        let spawn_pty = self.spawn_pty;

        for tab in &mut self.tabs {
            let cmd_changed = tab.command_override != command_override;
            let cwd_changed = tab.display_cwd != display_cwd;
            if cwd_changed {
                tab.display_cwd.clone_from(&display_cwd);
                changed = true;
            }
            if !cmd_changed {
                if command_override.is_some() {
                    if tab.display_mode != TerminalDisplayMode::Interactive {
                        tab.display_mode = TerminalDisplayMode::Interactive;
                        changed = true;
                    }
                    if spawn_pty && tab.interactive_pty.is_none() {
                        tab.ensure_interactive_started(cx);
                        changed = true;
                    }
                }
                continue;
            }

            let was_remote = tab.command_override.is_some();
            tab.command_override.clone_from(&command_override);
            changed = true;

            if command_override.is_some() {
                tab.display_mode = TerminalDisplayMode::Interactive;
                if spawn_pty {
                    if tab.interactive_pty.is_some() || tab.interactive_running {
                        tab.restart_interactive(cx);
                    } else {
                        tab.ensure_interactive_started(cx);
                    }
                }
            } else if was_remote {
                if default_mode == TerminalDisplayMode::MultiBuffer {
                    tab.stop_interactive();
                    tab.display_mode = TerminalDisplayMode::MultiBuffer;
                    if spawn_pty {
                        tab.ensure_block_session_started(working_dir.clone(), cx);
                    }
                } else if spawn_pty && (tab.interactive_pty.is_some() || tab.interactive_running) {
                    tab.restart_interactive(cx);
                }
            }
        }

        self.options.command_override = command_override;
        self.options.display_cwd = display_cwd;

        if changed {
            cx.notify();
        }
    }

    /// Updates the daemon-backed [`RemotePtyConnector`] for this panel without killing
    /// already-attached remote tabs.
    pub fn set_remote_pty_connector(
        &mut self,
        connector: Option<&Arc<dyn RemotePtyConnector>>,
        display_cwd: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.options.remote_pty_connector = connector.cloned();
        self.options.command_override = None;
        if let Some(cwd) = display_cwd {
            self.options.display_cwd = Some(cwd.to_owned());
        }
        for tab in &mut self.tabs {
            tab.remote_pty_connector = connector.cloned();
            tab.command_override = None;
            if let Some(cwd) = display_cwd {
                tab.display_cwd = Some(cwd.to_owned());
            }
            if connector.is_some() {
                tab.display_mode = TerminalDisplayMode::Interactive;
            }
        }
        cx.notify();
    }

    /// Adopts existing persistent daemon PTYs into tabs (skipping any `pty_id` already attached).
    ///
    /// If `ptys` is empty and the panel has a deferred unstarted initial tab, starts a fresh
    /// remote PTY in that tab so the user immediately gets a live remote shell.
    pub fn sync_adopted_remote_ptys(
        &mut self,
        ptys: Vec<RemotePtyAdoptSpec>,
        cx: &mut Context<Self>,
    ) {
        if self.options.remote_pty_connector.is_none() {
            return;
        }
        self.options.defer_initial_remote_spawn = false;

        let already_attached: std::collections::HashSet<String> = self
            .tabs
            .iter()
            .filter_map(TerminalTab::remote_pty_id)
            .collect();

        let to_adopt: Vec<RemotePtyAdoptSpec> = ptys
            .into_iter()
            .filter(|spec| !already_attached.contains(&spec.pty_id))
            .collect();

        if to_adopt.is_empty() {
            // No pre-existing daemon PTYs to adopt: start any deferred unstarted tab.
            let spawn_pty = self.spawn_pty;
            if spawn_pty {
                for tab in &mut self.tabs {
                    if tab.interactive_pty.is_none() && !tab.interactive_running {
                        tab.ensure_interactive_started(cx);
                    }
                }
            }
            cx.notify();
            return;
        }

        let mut iter = to_adopt.into_iter();
        // Reuse a single unstarted deferred placeholder tab if one exists.
        if let Some(placeholder) = self
            .tabs
            .iter_mut()
            .find(|t| t.interactive_pty.is_none() && !t.interactive_running)
            && let Some(first) = iter.next()
        {
            placeholder.pending_remote_pty_id = Some(first.pty_id);
            if placeholder.custom_title.is_none() {
                placeholder.custom_title = first.title;
            }
            if self.spawn_pty {
                placeholder.ensure_interactive_started(cx);
            }
        }

        for spec in iter {
            let tab = TerminalTab::new_with_remote_pty(
                self.working_dir.clone(),
                &self.options,
                Some(spec.pty_id),
                spec.title,
                self.spawn_pty,
                cx,
            );
            let id = tab.id;
            self.tabs.push(tab);
            if self.active_tab_id == 0 {
                self.active_tab_id = id;
            }
        }
        cx.notify();
    }

    pub fn create_tab(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let tab = TerminalTab::new_with_remote_pty(
            self.working_dir.clone(),
            &self.options,
            None,
            None,
            self.spawn_pty,
            cx,
        );
        let id = tab.id;
        let focus = if tab.is_showing_interactive() {
            tab.interactive_focus.clone()
        } else {
            tab.input_focus.clone()
        };
        self.tabs.push(tab);
        self.active_tab_id = id;
        if let Some(w) = window {
            w.focus(&focus, cx);
        }
        cx.notify();
    }

    pub fn close_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) {
            let mut removed = self.tabs.remove(pos);
            // Explicitly closing a tab terminates its PTY (including persistent remote daemon PTYs).
            removed.kill_interactive();
            let removed_ids: Vec<u64> = removed
                .inline_quote_slots
                .drain(..)
                .map(|s| s.block.id)
                .collect();
            if self.renaming_tab_id == Some(tab_id) {
                self.renaming_tab_id = None;
                self.rename_focus_sub = None;
            }
            if self.tabs.is_empty() {
                self.active_tab_id = 0;
            } else if self.active_tab_id == tab_id {
                let next_idx = pos.min(self.tabs.len() - 1);
                self.active_tab_id = self.tabs[next_idx].id;
            }
            if !removed_ids.is_empty() {
                cx.emit(TerminalPanelEvent::InlineQuoteSlotsRemoved(removed_ids));
            }
            cx.notify();
        }
    }

    pub fn select_tab(&mut self, tab_id: u64, window: &mut Window, cx: &mut Context<Self>) {
        self.active_tab_id = tab_id;
        if let Some(tab) = self.active_tab_mut() {
            tab.block_view_state.scroll_state.output_selection_armed = false;
            let focus = if tab.is_showing_interactive() {
                tab.interactive_focus.clone()
            } else {
                tab.input_focus.clone()
            };
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub fn toggle_active_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let spawn_pty = self.spawn_pty;
        let working_dir = self.working_dir.clone();
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        // Remote tabs run exclusively in Interactive PTY mode (BlockTerminalSession is local-only).
        if tab.is_remote_tab() {
            return;
        }
        tab.block_view_state.scroll_state.output_selection_armed = false;
        if tab.display_mode == TerminalDisplayMode::MultiBuffer {
            tab.display_mode = TerminalDisplayMode::Interactive;
            if spawn_pty {
                tab.ensure_interactive_started(cx);
            }
            let focus = tab.interactive_focus.clone();
            window.focus(&focus, cx);
        } else {
            tab.display_mode = TerminalDisplayMode::MultiBuffer;
            if spawn_pty {
                tab.ensure_block_session_started(working_dir, cx);
            }
            let focus = tab.input_focus.clone();
            window.focus(&focus, cx);
        }
        cx.notify();
    }

    pub fn restart_active(&mut self, cx: &mut Context<Self>) {
        let removed_ids = {
            let Some(tab) = self.active_tab_mut() else {
                return;
            };
            if tab.is_showing_interactive() && !tab.block_session.is_alternate_buffer_active {
                tab.restart_interactive(cx);
                Vec::new()
            } else {
                tab.block_session.restart();
                tab.block_view_state.scroll_state.reset_scroll();
                tab.inline_quote_slots
                    .drain(..)
                    .map(|s| s.block.id)
                    .collect()
            }
        };
        if !removed_ids.is_empty() {
            cx.emit(TerminalPanelEvent::InlineQuoteSlotsRemoved(removed_ids));
        }
        cx.notify();
    }

    pub fn renaming_tab_id(&self) -> Option<u64> {
        self.renaming_tab_id
    }

    pub fn rename_input(&self) -> &gpui::Entity<TextInput> {
        &self.rename_input
    }

    pub fn active_tab(&self) -> Option<&TerminalTab> {
        self.tabs
            .iter()
            .find(|t| t.id == self.active_tab_id)
            .or_else(|| self.tabs.first())
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut TerminalTab> {
        let id = self.active_tab_id;
        if self.tabs.iter().any(|t| t.id == id) {
            self.tabs.iter_mut().find(|t| t.id == id)
        } else {
            self.tabs.first_mut()
        }
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        self.rename_focus_sub = None;
        if let Some(id) = self.renaming_tab_id.take()
            && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id)
        {
            let trimmed = self.rename_input.read(cx).value().trim().to_owned();
            let auto_title = folder_display_name(&tab.block_session.current_directory);
            tab.custom_title =
                if trimmed.is_empty() || (tab.custom_title.is_none() && trimmed == auto_title) {
                    None
                } else {
                    Some(trimmed)
                };
            cx.notify();
        }
    }

    /// Renders the tab bar and trailing mode/restart/new-tab actions for `PanelView::header_extra`.
    pub fn render_header_extra(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let active_id = self.active_tab_id;
        let can_close = true;
        let renaming_id = self.renaming_tab_id;
        let icon_scale = aera_ui::icon_scale();
        let close_slot_min = px(11.0 * icon_scale + 3.0);
        let action_btn_min = px(13.0 * icon_scale + 6.0);

        let mut tabs_row = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(aera_ui::rem_px(3.0))
            .overflow_hidden();

        for tab in &self.tabs {
            let tab_id = tab.id;
            let is_active = tab_id == active_id;
            let is_renaming = renaming_id == Some(tab_id);
            let tab_group = SharedString::from(format!("term-tab-{tab_id}"));

            let dot_color = if tab.is_running() {
                theme.gutter_foreground
            } else if tab.last_exit_code().is_some_and(|c| c != 0) {
                theme.failure
            } else {
                theme.success
            };
            let dot_color = if is_active {
                dot_color
            } else {
                dot_color.alpha(0.5)
            };

            let label_el = if is_renaming {
                div()
                    .id(("term-rename", tab_id))
                    .w(aera_ui::rem_px(110.0))
                    .max_w(aera_ui::rem_px(140.0))
                    .text_size(aera_ui::rem_px(12.5))
                    .line_height(aera_ui::rem_px(16.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.key == "escape" {
                            cx.stop_propagation();
                            this.renaming_tab_id = None;
                            this.rename_focus_sub = None;
                            if let Some(tab) = this.active_tab() {
                                let focus = if tab.is_showing_interactive() {
                                    tab.interactive_focus.clone()
                                } else {
                                    tab.input_focus.clone()
                                };
                                window.focus(&focus, cx);
                            }
                            cx.notify();
                        }
                    }))
                    .child(self.rename_input.clone())
                    .into_any_element()
            } else {
                div()
                    .min_w_0()
                    .mb(aera_ui::rem_px(2.0))
                    .text_size(aera_ui::rem_px(12.5))
                    .line_height(aera_ui::rem_px(16.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if is_active {
                        theme.foreground
                    } else {
                        theme.foreground.alpha(0.45)
                    })
                    .truncate()
                    .child(tab.display_title())
                    .into_any_element()
            };

            let mut pill = div()
                .id(("term-tab", tab_id))
                .group(tab_group.clone())
                .min_h(aera_ui::rem_px(22.0))
                .max_w(aera_ui::rem_px(150.0))
                .pl(aera_ui::rem_px(8.0))
                .pr(aera_ui::rem_px(4.0))
                .rounded(aera_ui::rem_px(5.0))
                .when(is_renaming, |el| el.bg(theme.foreground.alpha(0.12)))
                .when(is_active && !is_renaming, |el| {
                    el.bg(theme.foreground.alpha(0.08))
                })
                .hover(|s| {
                    if is_renaming {
                        s
                    } else if is_active {
                        s.bg(theme.foreground.alpha(0.10))
                    } else {
                        s.bg(theme.foreground.alpha(0.05))
                    }
                })
                .cursor(CursorStyle::PointingHand)
                .flex()
                .items_center()
                .gap(aera_ui::rem_px(4.0))
                .flex_shrink_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        if ev.click_count == 2 {
                            if this.renaming_tab_id.is_some()
                                && this.renaming_tab_id != Some(tab_id)
                            {
                                this.commit_rename(cx);
                            }
                            this.active_tab_id = tab_id;
                            let initial_title = this
                                .tabs
                                .iter()
                                .find(|t| t.id == tab_id)
                                .map_or_else(String::new, TerminalTab::display_title);
                            this.rename_input.update(cx, |input, cx| {
                                input.set_value(initial_title, cx);
                                input.select_all_text(cx);
                            });
                            this.renaming_tab_id = Some(tab_id);
                            let focus = this.rename_input.focus_handle(cx);
                            this.rename_focus_sub =
                                Some(cx.on_focus_out(&focus, window, |this, _, _, cx| {
                                    this.rename_focus_sub = None;
                                    if this.renaming_tab_id.is_some() {
                                        this.commit_rename(cx);
                                    }
                                }));
                            window.focus(&focus, cx);
                            cx.notify();
                        } else {
                            this.commit_rename(cx);
                            this.select_tab(tab_id, window, cx);
                        }
                    }),
                )
                .child(label_el);

            let close_group = SharedString::from(format!("term-tab-close-{tab_id}"));
            let close_or_dot = div()
                .relative()
                .w(aera_ui::rem_px(14.0))
                .h(aera_ui::rem_px(14.0))
                .min_w(close_slot_min)
                .min_h(close_slot_min)
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(aera_ui::rem_px(6.0))
                        .h(aera_ui::rem_px(6.0))
                        .rounded_full()
                        .bg(dot_color)
                        .when(can_close, |el| {
                            el.group_hover(tab_group.clone(), |s| s.opacity(0.0))
                        }),
                )
                .when(can_close, |el| {
                    el.child(
                        div()
                            .id(("term-tab-close", tab_id))
                            .group(close_group.clone())
                            .absolute()
                            .inset_0()
                            .opacity(0.0)
                            .group_hover(tab_group, |s| s.opacity(1.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_tab(tab_id, cx);
                                }),
                            )
                            .child(
                                icon_svg(ICON_CLOSE, 11.0, theme.foreground.alpha(0.7))
                                    .group_hover(close_group, move |s| {
                                        s.text_color(theme.foreground)
                                    }),
                            ),
                    )
                });

            pill = pill.child(close_or_dot);
            tabs_row = tabs_row.child(pill);
        }

        // Empty space: double-click creates a new tab.
        tabs_row = tabs_row.child(
            div()
                .id("term-tabs-spacer")
                .flex_1()
                .h_full()
                .min_w(aera_ui::rem_px(16.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        if ev.click_count == 2 {
                            cx.stop_propagation();
                            this.create_tab(Some(window), cx);
                        }
                    }),
                ),
        );

        let has_command_override = self.active_tab().is_some_and(TerminalTab::is_remote_tab);
        let is_interactive = self
            .active_tab()
            .is_some_and(TerminalTab::is_showing_interactive);
        let is_running = self.active_tab().is_some_and(TerminalTab::is_running);

        let mode_icon = if is_interactive {
            ICON_COLLAPSE_ALL
        } else {
            ICON_TERMINAL
        };

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap_1()
            .child(tabs_row)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(aera_ui::rem_px(2.0))
                    .flex_shrink_0()
                    .when(!has_command_override, |el| {
                        el.child(
                            div()
                                .id("term-mode-toggle")
                                .w(aera_ui::rem_px(22.0))
                                .h(aera_ui::rem_px(22.0))
                                .min_w(action_btn_min)
                                .min_h(action_btn_min)
                                .rounded(aera_ui::rem_px(5.0))
                                .hover(|s| s.bg(theme.foreground.alpha(0.08)))
                                .cursor(CursorStyle::PointingHand)
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.toggle_active_mode(window, cx);
                                    }),
                                )
                                .child(icon_svg(mode_icon, 13.0, theme.foreground.alpha(0.8))),
                        )
                    })
                    .when(is_interactive && !is_running, |el| {
                        el.child(
                            div()
                                .id("term-restart")
                                .w(aera_ui::rem_px(22.0))
                                .h(aera_ui::rem_px(22.0))
                                .min_w(action_btn_min)
                                .min_h(action_btn_min)
                                .rounded(aera_ui::rem_px(5.0))
                                .hover(|s| s.bg(theme.foreground.alpha(0.08)))
                                .cursor(CursorStyle::PointingHand)
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.restart_active(cx);
                                    }),
                                )
                                .child(icon_svg(ICON_REFRESH, 12.0, theme.foreground.alpha(0.8))),
                        )
                    })
                    .child(
                        div()
                            .id("term-new-tab")
                            .w(aera_ui::rem_px(22.0))
                            .h(aera_ui::rem_px(22.0))
                            .min_w(action_btn_min)
                            .min_h(action_btn_min)
                            .rounded(aera_ui::rem_px(5.0))
                            .hover(|s| s.bg(theme.foreground.alpha(0.08)))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.create_tab(Some(window), cx);
                                }),
                            )
                            .child(icon_svg(ICON_PLUS, 13.0, theme.foreground.alpha(0.85))),
                    ),
            )
            .into_any_element()
    }
}

impl Focusable for TerminalPanel {
    fn focus_handle(&self, _cx: &gpui::App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for TerminalPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(focus) = self.pending_inline_focus.take() {
            window.focus(&focus, cx);
        }
        if self.renaming_tab_id.is_some() && !self.rename_input.focus_handle(cx).is_focused(window)
        {
            self.commit_rename(cx);
        }
        let theme = self.theme;
        let Some(tab) = self.active_tab() else {
            return div()
                .size_full()
                .bg(theme.background)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(aera_ui::rem_px(10.0))
                .child(icon_svg(ICON_TERMINAL, 28.0, theme.gutter_foreground))
                .child(
                    div()
                        .text_size(aera_ui::rem_px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground.alpha(0.7))
                        .child("No Terminals Open"),
                )
                .child(
                    div()
                        .id("term-empty-new")
                        .px(aera_ui::rem_px(12.0))
                        .py(aera_ui::rem_px(6.0))
                        .rounded(aera_ui::rem_px(6.0))
                        .bg(theme.accent.alpha(0.2))
                        .hover(|s| s.bg(theme.accent.alpha(0.3)))
                        .cursor(CursorStyle::PointingHand)
                        .text_size(aera_ui::rem_px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.accent)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.create_tab(Some(window), cx);
                            }),
                        )
                        .child("New Terminal"),
                )
                .into_any_element();
        };

        let tab_id = tab.id;
        if !tab.is_showing_interactive() {
            let input_focus = tab.input_focus.clone();
            let search_input = tab.search_input.clone();
            let is_focused = input_focus.is_focused(window);
            return render_block_terminal(
                tab_id,
                &tab.block_session,
                &tab.block_view_state,
                theme,
                &input_focus,
                is_focused,
                &search_input,
                |this: &Self| this.active_tab().map(|t| &t.block_session),
                |this: &Self| this.active_tab().map(|t| &t.block_view_state.scroll_state),
                |this: &mut Self| {
                    this.active_tab_mut()
                        .map(|t| &mut t.block_view_state.scroll_state)
                },
                |this: &Self| this.active_tab().map(|t| &t.block_view_state),
                |this: &mut Self| this.active_tab_mut().map(|t| &mut t.block_view_state),
                |this: &Self| {
                    this.active_tab()
                        .map_or(&[][..], |t| t.inline_quote_slots.as_slice())
                },
                |this, slot_id, height, cx| {
                    this.set_inline_quote_height(slot_id, height, cx);
                },
                |this, block_id, _, cx| {
                    if let Some(tab) = this.active_tab_mut()
                        && let Some(b) = tab
                            .block_session
                            .blocks
                            .iter_mut()
                            .find(|b| b.id == block_id)
                    {
                        b.is_collapsed = !b.is_collapsed;
                        cx.notify();
                    }
                },
                |this, block_id, _, cx| {
                    let text = this.active_tab().and_then(|tab| {
                        tab.block_session
                            .blocks
                            .iter()
                            .find(|b| b.id == block_id)
                            .map(|b| {
                                let out = b.plain_output();
                                if out.is_empty() {
                                    b.command.clone()
                                } else {
                                    out
                                }
                            })
                    });
                    if let Some(text) = text {
                        cx.write_clipboard(
                            gpui::ClipboardKind::Standard,
                            ClipboardItem::new_string(text),
                        );
                    }
                },
                |this, sug_idx, _, cx| {
                    if let Some(tab) = this.active_tab_mut() {
                        tab.block_view_state.selected_suggestion = sug_idx;
                        tab.block_view_state.apply_selected_completion();
                        cx.notify();
                    }
                },
                |this, _, cx| {
                    let mut submitted_tab = None;
                    if let Some(tab) = this.active_tab_mut() {
                        let cmd = std::mem::take(&mut tab.block_view_state.input_text);
                        tab.block_view_state.cursor_pos = 0;
                        tab.block_view_state.hide_completions();
                        tab.block_session.execute(&cmd);
                        tab.block_view_state.scroll_to_bottom();
                        submitted_tab = Some(tab.id);
                    }
                    if let Some(id) = submitted_tab {
                        this.prune_slots_if_empty(id, cx);
                        cx.notify();
                    }
                },
                |this, _, cx| {
                    if let Some(tab) = this.active_tab_mut() {
                        tab.block_session.cancel_running();
                        cx.notify();
                    }
                },
                |this, window, cx| {
                    this.toggle_active_mode(window, cx);
                },
                |this, ev, window, cx| {
                    if this.try_emit_inline_quote(ev, cx) {
                        cx.stop_propagation();
                        return;
                    }
                    let mut handled_tab = None;
                    let mut pending_req = None;
                    if let Some(tab) = this.active_tab_mut()
                        && tab
                            .block_view_state
                            .handle_key_down(ev, &mut tab.block_session, cx)
                    {
                        if aera_ui::is_primary_modifier_only(&ev.keystroke.modifiers)
                            && ev.keystroke.key == "f"
                        {
                            let query = tab.block_view_state.scroll_state.search_query.clone();
                            tab.search_input.update(cx, |input, cx| {
                                if input.value() != query {
                                    input.set_value(query, cx);
                                }
                                input.select_all_text(cx);
                            });
                            let sf = tab.search_focus.clone();
                            window.focus(&sf, cx);
                        } else if ev.keystroke.key == "enter" && !ev.keystroke.modifiers.shift {
                            tab.block_view_state.scroll_to_bottom();
                        } else if ev.keystroke.key == "tab"
                            && let Some(pending) = &tab.block_view_state.pending_native_completion
                        {
                            pending_req = Some((tab.id, pending.request_id));
                        }
                        handled_tab = Some(tab.id);
                    }
                    if let Some((tab_id, req_id)) = pending_req {
                        TerminalTab::spawn_completion_timeout(tab_id, req_id, cx);
                    }
                    if let Some(id) = handled_tab {
                        this.prune_slots_if_empty(id, cx);
                        cx.notify();
                    }
                },
                |this, action, window, cx| {
                    let Some(tab) = this.active_tab_mut() else {
                        return;
                    };
                    match action {
                        SearchAction::Prev => {
                            tab.block_view_state
                                .scroll_state
                                .prev_search_match(&tab.block_session.blocks);
                        }
                        SearchAction::Next => {
                            tab.block_view_state
                                .scroll_state
                                .next_search_match(&tab.block_session.blocks);
                        }
                        SearchAction::Close => {
                            tab.block_view_state.scroll_state.close_search();
                            tab.search_input.update(cx, |input, cx| {
                                if !input.value().is_empty() {
                                    input.set_value("", cx);
                                }
                            });
                            let inf = tab.input_focus.clone();
                            window.focus(&inf, cx);
                        }
                        SearchAction::FocusSearch => {
                            let sf = tab.search_focus.clone();
                            window.focus(&sf, cx);
                        }
                        SearchAction::SelectAll => {
                            tab.search_input.update(cx, |input, cx| {
                                input.select_all_text(cx);
                            });
                            let sf = tab.search_focus.clone();
                            window.focus(&sf, cx);
                        }
                    }
                    cx.notify();
                },
                |this, action, window, cx| {
                    let Some(tab) = this.active_tab_mut() else {
                        return;
                    };
                    let tab_id = tab.id;
                    let input_focus = tab.input_focus.clone();
                    match action {
                        FolderMenuAction::ToggleMenu => {
                            let cwd = tab.block_session.current_directory.clone();
                            tab.block_view_state.toggle_folder_menu(&cwd);
                            let opened = tab.block_view_state.folder_menu_open;
                            if opened {
                                window.focus(&input_focus, cx);
                            }
                            cx.notify();
                            if opened {
                                cx.spawn(async move |weak, cx| {
                                    let scan_dir = cwd.clone();
                                    let subs = cx
                                        .background_executor()
                                        .spawn(async move {
                                            crate::block_view::BlockViewState::list_subfolders(
                                                &scan_dir,
                                            )
                                        })
                                        .await;
                                    let _ = weak.update(cx, |this, cx| {
                                        if let Some(tab) =
                                            this.tabs.iter_mut().find(|t| t.id == tab_id)
                                            && tab.block_view_state.folder_menu_open
                                            && tab.block_session.current_directory == cwd
                                        {
                                            tab.block_view_state.cached_subfolders = subs;
                                            cx.notify();
                                        }
                                    });
                                })
                                .detach();
                            }
                        }
                        FolderMenuAction::CloseMenu => {
                            tab.block_view_state.folder_menu_open = false;
                            tab.block_view_state.folder_submenu = None;
                            cx.notify();
                        }
                        FolderMenuAction::ChooseFolder => {
                            tab.block_view_state.folder_menu_open = false;
                            tab.block_view_state.folder_submenu = None;
                            cx.notify();
                            let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
                                files: false,
                                directories: true,
                                multiple: false,
                                prompt: Some("Choose Folder".into()),
                            });
                            cx.spawn(async move |weak, cx| {
                                if let Ok(Ok(Some(paths))) = rx.await
                                    && let Some(dir) = paths.into_iter().next()
                                {
                                    let _ = weak.update(cx, |this, cx| {
                                        if let Some(tab) =
                                            this.tabs.iter_mut().find(|t| t.id == tab_id)
                                        {
                                            tab.block_session.change_directory(&dir);
                                            cx.notify();
                                        }
                                    });
                                }
                            })
                            .detach();
                        }
                        FolderMenuAction::RevealInFinder => {
                            let cwd = tab.block_session.current_directory.clone();
                            tab.block_view_state.folder_menu_open = false;
                            tab.block_view_state.folder_submenu = None;
                            cx.open_with_system(&cwd);
                            cx.notify();
                        }
                        FolderMenuAction::CopyPath => {
                            let path = tab.block_session.current_directory.display().to_string();
                            tab.block_view_state.folder_menu_open = false;
                            tab.block_view_state.folder_submenu = None;
                            cx.write_clipboard(
                                gpui::ClipboardKind::Standard,
                                ClipboardItem::new_string(path),
                            );
                            cx.notify();
                        }
                        FolderMenuAction::GoToParent => {
                            if let Some(parent) = tab
                                .block_session
                                .current_directory
                                .parent()
                                .map(PathBuf::from)
                            {
                                tab.block_session.change_directory(&parent);
                            }
                            tab.block_view_state.folder_menu_open = false;
                            tab.block_view_state.folder_submenu = None;
                            cx.notify();
                        }
                        FolderMenuAction::GoToHome => {
                            if let Some(home) = aera_ui::home_dir() {
                                tab.block_session.change_directory(&home);
                            }
                            tab.block_view_state.folder_menu_open = false;
                            tab.block_view_state.folder_submenu = None;
                            cx.notify();
                        }
                        FolderMenuAction::OpenSubmenu(sub) => {
                            tab.block_view_state.folder_submenu =
                                if tab.block_view_state.folder_submenu == sub {
                                    None
                                } else {
                                    sub
                                };
                            cx.notify();
                        }
                        FolderMenuAction::SelectFolder(dir) => {
                            tab.block_session.change_directory(&dir);
                            tab.block_view_state.folder_menu_open = false;
                            tab.block_view_state.folder_submenu = None;
                            cx.notify();
                        }
                    }
                },
                cx,
            )
            .into_any_element();
        }

        // Interactive mode (either explicit or alternate screen buffer from block session).
        let is_alt_from_block = tab.block_session.is_alternate_buffer_active;
        let screen = if is_alt_from_block {
            &tab.block_session.alt_screen
        } else {
            &tab.interactive_screen
        };
        let interactive_focus = tab.interactive_focus.clone();
        let is_focused = interactive_focus.is_focused(window);
        let entity = cx.entity().clone();

        render_interactive_terminal(
            tab_id,
            screen,
            &tab.interactive_state,
            theme,
            &interactive_focus,
            is_focused,
            move |cols, rows, bounds, _, app| {
                let entity = entity.clone();
                app.defer(move |app| {
                    entity.update(app, |this, cx| {
                        if let Some(tab) = this.active_tab_mut() {
                            tab.interactive_state.last_bounds = bounds;
                            if tab.block_session.is_alternate_buffer_active {
                                tab.block_session.resize_pty(cols, rows);
                            } else {
                                tab.interactive_screen
                                    .resize(usize::from(cols), usize::from(rows));
                                if let Some(pty) = &tab.interactive_pty {
                                    pty.resize(cols, rows);
                                }
                            }
                            cx.notify();
                        }
                    });
                });
            },
            |this, ev: &KeyDownEvent, _, cx| {
                let Some(tab) = this.active_tab_mut() else {
                    return;
                };
                let ks = &ev.keystroke;
                let terminal_shortcut_mod = if cfg!(target_os = "macos") {
                    ks.modifiers.platform && !ks.modifiers.control && !ks.modifiers.alt
                } else {
                    ks.modifiers.control
                        && ks.modifiers.shift
                        && !ks.modifiers.platform
                        && !ks.modifiers.alt
                };
                if terminal_shortcut_mod {
                    match ks.key.as_str() {
                        "c" => {
                            let screen = if tab.block_session.is_alternate_buffer_active {
                                &tab.block_session.alt_screen
                            } else {
                                &tab.interactive_screen
                            };
                            copy_selection_to_clipboard(&tab.interactive_state, screen, cx);
                            return;
                        }
                        "v" => {
                            if !tab.block_session.is_alternate_buffer_active
                                && let Some(pty) = &tab.interactive_pty
                            {
                                paste_from_clipboard(&tab.interactive_screen, pty.as_ref(), cx);
                            }
                            return;
                        }
                        "k" => {
                            if !tab.block_session.is_alternate_buffer_active {
                                tab.interactive_screen.clear_all();
                                tab.interactive_state.scroll_offset = 0;
                                cx.notify();
                            }
                            return;
                        }
                        "backspace" | "delete" | "left" | "right" if cfg!(target_os = "macos") => {}
                        _ => {
                            if cfg!(target_os = "macos") {
                                return;
                            }
                        }
                    }
                }

                let app_cursor = if tab.block_session.is_alternate_buffer_active {
                    tab.block_session.alt_screen.application_cursor_keys
                } else {
                    tab.interactive_screen.application_cursor_keys
                };
                if let Some(bytes) = encode_key_event(ev, app_cursor) {
                    tab.interactive_state.scroll_offset = 0;
                    tab.interactive_state.clear_selection();
                    if tab.block_session.is_alternate_buffer_active {
                        tab.block_session.send_raw_bytes(&bytes);
                    } else if let Some(pty) = &tab.interactive_pty {
                        pty.write_bytes(&bytes);
                    }
                    cx.notify();
                }
            },
            |this, ev: &ScrollEvent, _, cx| {
                let Some(tab) = this.active_tab_mut() else {
                    return;
                };
                if ev.touch_phase == gpui::TouchPhase::Started {
                    tab.interactive_state.scroll_remainder_px = 0.0;
                }
                let line_h = tab.interactive_state.line_height();
                let delta = ev
                    .delta
                    .pixel_delta(px(line_h), tab.interactive_state.last_bounds.size);
                let dy = f32::from(delta.y);
                if !line_h.is_finite() || line_h <= 0.0 || !dy.is_finite() {
                    return;
                }
                if !tab.interactive_state.scroll_remainder_px.is_finite() {
                    tab.interactive_state.scroll_remainder_px = 0.0;
                }
                tab.interactive_state.scroll_remainder_px += dy;
                let lines = (tab.interactive_state.scroll_remainder_px / line_h).trunc() as isize;
                if lines == 0 {
                    return;
                }
                tab.interactive_state.scroll_remainder_px -= lines as f32 * line_h;

                let is_alt = tab.block_session.is_alternate_buffer_active;
                let (tracking, format, app_cursor, is_alt_buf) = {
                    let s = if is_alt {
                        &tab.block_session.alt_screen
                    } else {
                        &tab.interactive_screen
                    };
                    (
                        s.mouse_tracking_mode,
                        s.mouse_format,
                        s.application_cursor_keys,
                        s.is_alternate_buffer,
                    )
                };

                if tracking != MouseTrackingMode::None {
                    let (col, row) = {
                        let s = if is_alt {
                            &tab.block_session.alt_screen
                        } else {
                            &tab.interactive_screen
                        };
                        tab.interactive_state.point_to_1based_cell(ev.position, s)
                    };
                    let btn = if lines > 0 {
                        TermMouseButton::WheelUp
                    } else {
                        TermMouseButton::WheelDown
                    };
                    let steps = lines.unsigned_abs().min(5);
                    for _ in 0..steps {
                        if let Some(bytes) = encode_mouse_event(
                            btn,
                            TermMouseEventType::Press,
                            ev.modifiers,
                            col,
                            row,
                            format,
                        ) {
                            if is_alt {
                                tab.block_session.send_raw_bytes(&bytes);
                            } else if let Some(pty) = &tab.interactive_pty {
                                pty.write_bytes(&bytes);
                            }
                        }
                    }
                    return;
                }

                if is_alt_buf {
                    let seq: &[u8] = if lines > 0 {
                        if app_cursor { b"\x1bOA" } else { b"\x1b[A" }
                    } else if app_cursor {
                        b"\x1bOB"
                    } else {
                        b"\x1b[B"
                    };
                    let steps = lines.unsigned_abs().min(5);
                    for _ in 0..steps {
                        if is_alt {
                            tab.block_session.send_raw_bytes(seq);
                        } else if let Some(pty) = &tab.interactive_pty {
                            pty.write_bytes(seq);
                        }
                    }
                    return;
                }

                let max_scroll = tab.interactive_screen.scrollback.len();
                let cur = isize::try_from(tab.interactive_state.scroll_offset).unwrap_or(0);
                let next = cur
                    .saturating_add(lines)
                    .clamp(0, isize::try_from(max_scroll).unwrap_or(0));
                tab.interactive_state.scroll_offset = usize::try_from(next).unwrap_or(0);
                cx.notify();
            },
            |this, ev: &MouseDownEvent, window, cx| {
                let Some(tab) = this.active_tab_mut() else {
                    return;
                };
                let focus = tab.interactive_focus.clone();
                window.focus(&focus, cx);

                let is_alt = tab.block_session.is_alternate_buffer_active;
                let (tracking, format, col, row, grid_pt) = {
                    let s = if is_alt {
                        &tab.block_session.alt_screen
                    } else {
                        &tab.interactive_screen
                    };
                    let (c, r) = tab.interactive_state.point_to_1based_cell(ev.position, s);
                    let pt = tab.interactive_state.point_to_grid(ev.position, s);
                    (s.mouse_tracking_mode, s.mouse_format, c, r, pt)
                };

                if tracking != MouseTrackingMode::None && !ev.modifiers.shift {
                    let btn = match ev.button {
                        MouseButton::Right => TermMouseButton::Right,
                        MouseButton::Middle => TermMouseButton::Middle,
                        _ => TermMouseButton::Left,
                    };
                    tab.interactive_state.pressed_button = Some(btn);
                    if let Some(bytes) = encode_mouse_event(
                        btn,
                        TermMouseEventType::Press,
                        ev.modifiers,
                        col,
                        row,
                        format,
                    ) {
                        if is_alt {
                            tab.block_session.send_raw_bytes(&bytes);
                        } else if let Some(pty) = &tab.interactive_pty {
                            pty.write_bytes(&bytes);
                        }
                    }
                    return;
                }

                if ev.button == MouseButton::Left {
                    tab.interactive_state.selection_anchor = Some(grid_pt);
                    tab.interactive_state.selection_head = Some(grid_pt);
                    tab.interactive_state.is_selecting = true;
                    cx.notify();
                }
            },
            |this, ev: &MouseMoveEvent, _, cx| {
                let Some(tab) = this.active_tab_mut() else {
                    return;
                };
                let is_alt = tab.block_session.is_alternate_buffer_active;
                let (tracking, format, col, row, grid_pt) = {
                    let s = if is_alt {
                        &tab.block_session.alt_screen
                    } else {
                        &tab.interactive_screen
                    };
                    let (c, r) = tab.interactive_state.point_to_1based_cell(ev.position, s);
                    let pt = tab.interactive_state.point_to_grid(ev.position, s);
                    (s.mouse_tracking_mode, s.mouse_format, c, r, pt)
                };

                if tracking != MouseTrackingMode::None && !ev.modifiers.shift {
                    if let Some(btn) = tab.interactive_state.pressed_button {
                        if matches!(
                            tracking,
                            MouseTrackingMode::ButtonEvent | MouseTrackingMode::AnyEvent
                        ) && let Some(bytes) = encode_mouse_event(
                            btn,
                            TermMouseEventType::Drag,
                            ev.modifiers,
                            col,
                            row,
                            format,
                        ) {
                            if is_alt {
                                tab.block_session.send_raw_bytes(&bytes);
                            } else if let Some(pty) = &tab.interactive_pty {
                                pty.write_bytes(&bytes);
                            }
                        }
                    } else if tracking == MouseTrackingMode::AnyEvent
                        && let Some(bytes) = encode_mouse_event(
                            TermMouseButton::Release,
                            TermMouseEventType::Move,
                            ev.modifiers,
                            col,
                            row,
                            format,
                        )
                    {
                        if is_alt {
                            tab.block_session.send_raw_bytes(&bytes);
                        } else if let Some(pty) = &tab.interactive_pty {
                            pty.write_bytes(&bytes);
                        }
                    }
                    return;
                }

                if tab.interactive_state.is_selecting {
                    tab.interactive_state.selection_head = Some(grid_pt);
                    cx.notify();
                }
            },
            |this, ev: &MouseUpEvent, _, _| {
                let Some(tab) = this.active_tab_mut() else {
                    return;
                };
                tab.interactive_state.is_selecting = false;

                let is_alt = tab.block_session.is_alternate_buffer_active;
                let (tracking, format, col, row) = {
                    let s = if is_alt {
                        &tab.block_session.alt_screen
                    } else {
                        &tab.interactive_screen
                    };
                    let (c, r) = tab.interactive_state.point_to_1based_cell(ev.position, s);
                    (s.mouse_tracking_mode, s.mouse_format, c, r)
                };

                if let Some(btn) = tab.interactive_state.pressed_button.take()
                    && !matches!(tracking, MouseTrackingMode::None | MouseTrackingMode::X10)
                    && let Some(bytes) = encode_mouse_event(
                        btn,
                        TermMouseEventType::Release,
                        ev.modifiers,
                        col,
                        row,
                        format,
                    )
                {
                    if is_alt {
                        tab.block_session.send_raw_bytes(&bytes);
                    } else if let Some(pty) = &tab.interactive_pty {
                        pty.write_bytes(&bytes);
                    }
                }
            },
            cx,
        )
        .into_any_element()
    }
}
