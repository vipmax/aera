//! Multi-tab TerminalPanel GPUI entity with MultiBuffer and Interactive modes.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui::{
    AnyElement, ClipboardItem, Context, CursorStyle, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Render, ScrollEvent, Styled, Svg, Window, div,
    prelude::FluentBuilder as _, px, svg,
};

const ICON_TERMINAL: &[u8] = include_bytes!("../../../assets/icons/terminal.svg");
const ICON_COLLAPSE_ALL: &[u8] = include_bytes!("../../../assets/icons/collapse_all.svg");
const ICON_PLUS: &[u8] = include_bytes!("../../../assets/icons/plus.svg");
const ICON_REFRESH: &[u8] = include_bytes!("../../../assets/icons/refresh.svg");
const ICON_CLOSE: &[u8] = include_bytes!("../../../assets/icons/close.svg");

fn icon_svg(bytes: &'static [u8], size: f32, color: gpui::Rgba) -> Svg {
    svg()
        .data(bytes)
        .size(px(size))
        .flex_shrink_0()
        .text_color(color)
}

use crate::block_element::TerminalInlineQuoteSlot;
use crate::block_session::{BlockTerminalSession, folder_display_name};
use crate::block_view::{BlockViewState, FolderMenuAction, SearchAction, render_block_terminal};
use crate::color::TerminalTheme;
use crate::interactive_view::{
    InteractiveState, TermMouseButton, TermMouseEventType, copy_selection_to_clipboard,
    encode_key_event, encode_mouse_event, paste_from_clipboard, render_interactive_terminal,
};
use crate::pty::{PtyEvent, PtySession};
use crate::screen::{MouseTrackingMode, TerminalScreen};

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

/// Terminal display mode: collapsible command MultiBuffer or classic Interactive PTY.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TerminalDisplayMode {
    MultiBuffer,
    Interactive,
}

/// Configurable defaults for [`TerminalPanel`].
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalOptions {
    pub default_display_mode: TerminalDisplayMode,
    pub font_size: f32,
    pub shell: Option<String>,
}

impl Default for TerminalOptions {
    fn default() -> Self {
        Self {
            default_display_mode: TerminalDisplayMode::MultiBuffer,
            font_size: 12.0,
            shell: None,
        }
    }
}

/// A single terminal tab owning both a persistent MultiBuffer session and an Interactive PTY.
pub struct TerminalTab {
    pub id: u64,
    pub custom_title: Option<String>,
    pub display_mode: TerminalDisplayMode,
    pub block_session: BlockTerminalSession,
    pub block_view_state: BlockViewState,
    pub input_focus: FocusHandle,
    pub search_focus: FocusHandle,
    pub interactive_focus: FocusHandle,

    pub interactive_pty: Option<PtySession>,
    pub interactive_rx: Option<async_channel::Receiver<PtyEvent>>,
    pub interactive_screen: TerminalScreen,
    pub interactive_parser: vte::Parser,
    pub interactive_state: InteractiveState,
    pub interactive_running: bool,
    pub interactive_exit_code: Option<i32>,
    pub inline_quote_slots: Vec<TerminalInlineQuoteSlot>,
    pub shell_override: Option<String>,
    sync_flush_generation: u64,
}

impl std::fmt::Debug for TerminalTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalTab")
            .field("id", &self.id)
            .field("display_mode", &self.display_mode)
            .finish()
    }
}

impl TerminalTab {
    pub fn new(working_dir: PathBuf, cx: &mut Context<TerminalPanel>) -> Self {
        Self::new_with_options(working_dir, &TerminalOptions::default(), cx)
    }

    pub fn new_with_options(
        working_dir: PathBuf,
        options: &TerminalOptions,
        cx: &mut Context<TerminalPanel>,
    ) -> Self {
        let id = next_tab_id();
        let block_session = BlockTerminalSession::new(working_dir);
        let rx = block_session.event_rx.clone();
        Self::spawn_block_listener(id, rx, cx);

        let mut interactive_state = InteractiveState::default();
        if options.font_size.is_finite() {
            interactive_state.font_size = options.font_size.clamp(9.0, 24.0);
        }

        let mut tab = Self {
            id,
            custom_title: None,
            display_mode: options.default_display_mode,
            block_session,
            block_view_state: BlockViewState::default(),
            input_focus: cx.focus_handle(),
            search_focus: cx.focus_handle(),
            interactive_focus: cx.focus_handle(),
            interactive_pty: None,
            interactive_rx: None,
            interactive_screen: TerminalScreen::new(100, 30),
            interactive_parser: vte::Parser::new(),
            interactive_state,
            interactive_running: false,
            interactive_exit_code: None,
            inline_quote_slots: Vec::new(),
            shell_override: options.shell.clone(),
            sync_flush_generation: 0,
        };
        if tab.display_mode == TerminalDisplayMode::Interactive {
            tab.ensure_interactive_started(cx);
        }
        tab
    }

    fn spawn_block_listener(
        tab_id: u64,
        rx: async_channel::Receiver<PtyEvent>,
        cx: &mut Context<TerminalPanel>,
    ) {
        cx.spawn(async move |weak, cx| {
            while let Ok(ev) = rx.recv().await {
                let mut batch = Vec::with_capacity(16);
                batch.push(ev);
                while batch.len() < 64
                    && let Ok(more) = rx.try_recv()
                {
                    batch.push(more);
                }
                let updated = weak.update(cx, |panel, cx| {
                    if let Some(tab) = panel.tabs.iter_mut().find(|t| t.id == tab_id) {
                        let mut changed = false;
                        for ev in batch {
                            changed |= tab.block_session.handle_pty_event(ev);
                        }
                        if changed {
                            let sync_active = tab.block_session.is_alternate_buffer_active
                                && tab.block_session.alt_screen.synchronized_output;
                            if sync_active {
                                tab.sync_flush_generation =
                                    tab.sync_flush_generation.wrapping_add(1);
                                let sync_gen = tab.sync_flush_generation;
                                let timer = cx
                                    .background_executor()
                                    .timer(std::time::Duration::from_millis(50));
                                cx.spawn(async move |weak, cx| {
                                    timer.await;
                                    let _ = weak.update(cx, |panel, cx| {
                                        if let Some(tab) =
                                            panel.tabs.iter_mut().find(|t| t.id == tab_id)
                                            && tab.sync_flush_generation == sync_gen
                                            && tab.block_session.alt_screen.synchronized_output
                                        {
                                            tab.block_session.alt_screen.synchronized_output =
                                                false;
                                            cx.notify();
                                        }
                                    });
                                })
                                .detach();
                            } else {
                                tab.sync_flush_generation =
                                    tab.sync_flush_generation.wrapping_add(1);
                                tab.block_view_state.scroll_to_bottom_if_sticky();
                                cx.notify();
                            }
                        }
                    }
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn ensure_interactive_started(&mut self, cx: &mut Context<TerminalPanel>) {
        if self.interactive_pty.is_some() && self.interactive_running {
            return;
        }
        let (tx, rx) = async_channel::unbounded();
        let cols = u16::try_from(self.interactive_screen.cols).unwrap_or(100);
        let rows = u16::try_from(self.interactive_screen.rows).unwrap_or(30);
        if let Ok(pty) = PtySession::spawn_with_shell(
            &self.block_session.current_directory,
            cols,
            rows,
            tx,
            self.shell_override.as_deref(),
        ) {
            let tab_id = self.id;
            self.interactive_pty = Some(pty);
            self.interactive_rx = Some(rx.clone());
            self.interactive_running = true;
            self.interactive_exit_code = None;

            cx.spawn(async move |weak, cx| {
                while let Ok(ev) = rx.recv().await {
                    let mut batch = Vec::with_capacity(16);
                    batch.push(ev);
                    while batch.len() < 64
                        && let Ok(more) = rx.try_recv()
                    {
                        batch.push(more);
                    }
                    let updated = weak.update(cx, |panel, cx| {
                        if let Some(tab) = panel.tabs.iter_mut().find(|t| t.id == tab_id) {
                            let mut had_output = false;
                            let mut exited = false;
                            for ev in batch {
                                match ev {
                                    PtyEvent::Output(bytes) => {
                                        tab.interactive_parser
                                            .advance(&mut tab.interactive_screen, &bytes);
                                        if !tab.interactive_screen.pending_responses.is_empty()
                                            && let Some(pty) = &tab.interactive_pty
                                        {
                                            for resp in tab.interactive_screen.drain_responses() {
                                                pty.write_bytes(&resp);
                                            }
                                        }
                                        tab.interactive_state.scroll_offset = 0;
                                        had_output = true;
                                    }
                                    PtyEvent::Exited(code) => {
                                        tab.interactive_running = false;
                                        tab.interactive_exit_code = code;
                                        exited = true;
                                    }
                                }
                            }
                            if exited || (had_output && !tab.interactive_screen.synchronized_output)
                            {
                                tab.sync_flush_generation =
                                    tab.sync_flush_generation.wrapping_add(1);
                                cx.notify();
                            } else if had_output && tab.interactive_screen.synchronized_output {
                                tab.sync_flush_generation =
                                    tab.sync_flush_generation.wrapping_add(1);
                                let sync_gen = tab.sync_flush_generation;
                                let timer = cx
                                    .background_executor()
                                    .timer(std::time::Duration::from_millis(50));
                                cx.spawn(async move |weak, cx| {
                                    timer.await;
                                    let _ = weak.update(cx, |panel, cx| {
                                        if let Some(tab) =
                                            panel.tabs.iter_mut().find(|t| t.id == tab_id)
                                            && tab.sync_flush_generation == sync_gen
                                            && tab.interactive_screen.synchronized_output
                                        {
                                            tab.interactive_screen.synchronized_output = false;
                                            cx.notify();
                                        }
                                    });
                                })
                                .detach();
                            }
                        }
                    });
                    if updated.is_err() {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    pub fn restart_interactive(&mut self, cx: &mut Context<TerminalPanel>) {
        self.interactive_pty = None;
        self.interactive_running = false;
        self.interactive_screen.clear_all();
        self.ensure_interactive_started(cx);
    }

    pub fn is_showing_interactive(&self) -> bool {
        self.display_mode == TerminalDisplayMode::Interactive
            || self.block_session.is_alternate_buffer_active
    }

    pub fn is_running(&self) -> bool {
        if self.is_showing_interactive() {
            if self.block_session.is_alternate_buffer_active {
                self.block_session.is_process_running
            } else {
                self.interactive_running
            }
        } else {
            self.block_session.is_process_running
        }
    }

    pub fn last_exit_code(&self) -> Option<i32> {
        if self.is_showing_interactive() && !self.block_session.is_alternate_buffer_active {
            self.interactive_exit_code
        } else {
            self.block_session.blocks.last().and_then(|b| b.exit_code)
        }
    }

    pub fn display_title(&self) -> String {
        if let Some(custom) = &self.custom_title {
            let trimmed = custom.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
        folder_display_name(&self.block_session.current_directory)
    }
}

/// Multi-tab GPUI Terminal panel entity.
pub struct TerminalPanel {
    pub tabs: Vec<TerminalTab>,
    pub active_tab_id: u64,
    pub working_dir: PathBuf,
    pub theme: TerminalTheme,
    pub options: TerminalOptions,
    pub focus_handle: FocusHandle,
    pub inline_quote_enabled: bool,
    pub pending_inline_focus: Option<FocusHandle>,
    renaming_tab_id: Option<u64>,
    rename_text: String,
    rename_focus: FocusHandle,
}

impl std::fmt::Debug for TerminalPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalPanel")
            .field("tabs", &self.tabs.len())
            .field("active_tab_id", &self.active_tab_id)
            .finish()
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
        let initial_tab = TerminalTab::new_with_options(working_dir.clone(), &options, cx);
        let active_tab_id = initial_tab.id;
        Self {
            tabs: vec![initial_tab],
            active_tab_id,
            working_dir,
            theme,
            options,
            focus_handle: cx.focus_handle(),
            inline_quote_enabled: false,
            pending_inline_focus: None,
            renaming_tab_id: None,
            rename_text: String::new(),
            rename_focus: cx.focus_handle(),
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
        let clamped = font_size.clamp(9.0, 24.0);
        self.options.font_size = clamped;
        for tab in &mut self.tabs {
            tab.interactive_state.font_size = clamped;
        }
        cx.notify();
    }

    pub fn set_default_display_mode(&mut self, mode: TerminalDisplayMode) {
        self.options.default_display_mode = mode;
    }

    pub fn set_shell(&mut self, shell: Option<String>) {
        self.options.shell = shell.clone();
        for tab in &mut self.tabs {
            tab.shell_override = shell.clone();
        }
    }

    pub fn set_working_dir(&mut self, working_dir: PathBuf) {
        self.working_dir = working_dir.clone();
        for tab in &mut self.tabs {
            if !tab.block_session.is_process_running && tab.block_session.blocks.is_empty() {
                tab.block_session.change_directory(&working_dir);
            }
        }
    }

    pub fn create_tab(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let tab = TerminalTab::new_with_options(self.working_dir.clone(), &self.options, cx);
        let id = tab.id;
        let focus = tab.input_focus.clone();
        self.tabs.push(tab);
        self.active_tab_id = id;
        if let Some(w) = window {
            w.focus(&focus, cx);
        }
        cx.notify();
    }

    pub fn close_tab(&mut self, tab_id: u64, cx: &mut Context<Self>) {
        if let Some(pos) = self.tabs.iter().position(|t| t.id == tab_id) {
            let removed = self.tabs.remove(pos);
            let removed_ids: Vec<u64> = removed
                .inline_quote_slots
                .into_iter()
                .map(|s| s.block.id)
                .collect();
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
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        tab.block_view_state.scroll_state.output_selection_armed = false;
        if tab.display_mode == TerminalDisplayMode::MultiBuffer {
            tab.display_mode = TerminalDisplayMode::Interactive;
            tab.ensure_interactive_started(cx);
            let focus = tab.interactive_focus.clone();
            window.focus(&focus, cx);
        } else {
            tab.display_mode = TerminalDisplayMode::MultiBuffer;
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
        if let Some(id) = self.renaming_tab_id.take()
            && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id)
        {
            let trimmed = self.rename_text.trim().to_owned();
            tab.custom_title = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed)
            };
            cx.notify();
        }
    }

    fn flash_scrollbar(&mut self, is_interactive: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.active_tab_mut() else {
            return;
        };
        let tab_id = tab.id;
        let seq = if is_interactive {
            tab.interactive_state.scrollbar_visible = true;
            tab.interactive_state.scrollbar_seq =
                tab.interactive_state.scrollbar_seq.wrapping_add(1);
            tab.interactive_state.scrollbar_seq
        } else {
            tab.block_view_state.scrollbar_visible = true;
            tab.block_view_state.scrollbar_seq = tab.block_view_state.scrollbar_seq.wrapping_add(1);
            tab.block_view_state.scrollbar_seq
        };
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(900))
                .await;
            let _ = weak.update(cx, |this, cx| {
                if let Some(tab) = this.tabs.iter_mut().find(|t| t.id == tab_id) {
                    if is_interactive && tab.interactive_state.scrollbar_seq == seq {
                        tab.interactive_state.scrollbar_visible = false;
                        cx.notify();
                    } else if !is_interactive && tab.block_view_state.scrollbar_seq == seq {
                        tab.block_view_state.scrollbar_visible = false;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Renders the tab bar and trailing mode/restart/new-tab actions for `PanelView::header_extra`.
    pub fn render_header_extra(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme;
        let active_id = self.active_tab_id;
        let can_close = true;
        let renaming_id = self.renaming_tab_id;

        let mut tabs_row = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .items_center()
            .gap(px(3.0))
            .overflow_hidden();

        for tab in &self.tabs {
            let tab_id = tab.id;
            let is_active = tab_id == active_id;
            let is_renaming = renaming_id == Some(tab_id);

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
                    .min_w(px(40.0))
                    .max_w(px(140.0))
                    .text_size(px(11.0))
                    .line_height(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .track_focus(&self.rename_focus)
                    .on_key_down(cx.listener(|this, ev: &KeyDownEvent, _, cx| {
                        match ev.keystroke.key.as_str() {
                            "enter" => this.commit_rename(cx),
                            "escape" => {
                                this.renaming_tab_id = None;
                                cx.notify();
                            }
                            "backspace" => {
                                this.rename_text.pop();
                                cx.notify();
                            }
                            "space" => {
                                this.rename_text.push(' ');
                                cx.notify();
                            }
                            _ => {
                                if let Some(ch) = &ev.keystroke.key_char
                                    && !ev.keystroke.modifiers.platform
                                    && !ev.keystroke.modifiers.control
                                {
                                    this.rename_text.push_str(ch);
                                    cx.notify();
                                }
                            }
                        }
                    }))
                    .child(format!("{}|", self.rename_text))
                    .into_any_element()
            } else {
                div()
                    .min_w_0()
                    .text_size(px(11.0))
                    .line_height(px(14.0))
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
                .group("term-tab")
                .h(px(22.0))
                .max_w(px(150.0))
                .pl(px(8.0))
                .pr(px(4.0))
                .rounded(px(5.0))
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
                .gap(px(4.0))
                .flex_shrink_0()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                        if ev.click_count == 2 {
                            this.active_tab_id = tab_id;
                            this.rename_text = this
                                .tabs
                                .iter()
                                .find(|t| t.id == tab_id)
                                .map_or_else(String::new, TerminalTab::display_title);
                            this.renaming_tab_id = Some(tab_id);
                            window.focus(&this.rename_focus, cx);
                            cx.notify();
                        } else {
                            this.commit_rename(cx);
                            this.select_tab(tab_id, window, cx);
                        }
                    }),
                )
                .child(label_el);

            let close_or_dot = div()
                .relative()
                .w(px(14.0))
                .h(px(14.0))
                .rounded(px(7.0))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(3.0))
                        .bg(dot_color)
                        .when(can_close, |el| {
                            el.group_hover("term-tab", |s| s.opacity(0.0))
                        }),
                )
                .when(can_close, |el| {
                    el.child(
                        div()
                            .id(("term-tab-close", tab_id))
                            .absolute()
                            .inset_0()
                            .opacity(0.0)
                            .group_hover("term-tab", |s| s.opacity(1.0))
                            .rounded(px(7.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|s| s.bg(theme.gutter_foreground.alpha(0.35)))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_tab(tab_id, cx);
                                }),
                            )
                            .child(icon_svg(ICON_CLOSE, 9.0, theme.foreground.alpha(0.8))),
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
                .min_w(px(16.0))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                        if ev.click_count == 2 {
                            this.create_tab(Some(window), cx);
                        }
                    }),
                ),
        );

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
                    .gap(px(2.0))
                    .flex_shrink_0()
                    .child(
                        div()
                            .id("term-mode-toggle")
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(theme.foreground.alpha(0.08)))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
                                    this.toggle_active_mode(window, cx);
                                }),
                            )
                            .child(icon_svg(mode_icon, 13.0, theme.foreground.alpha(0.8))),
                    )
                    .when(is_interactive && !is_running, |el| {
                        el.child(
                            div()
                                .id("term-restart")
                                .w(px(22.0))
                                .h(px(22.0))
                                .rounded(px(5.0))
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
                            .w(px(22.0))
                            .h(px(22.0))
                            .rounded(px(5.0))
                            .hover(|s| s.bg(theme.foreground.alpha(0.08)))
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, window, cx| {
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
        let theme = self.theme;
        let Some(tab) = self.active_tab() else {
            return div()
                .size_full()
                .bg(theme.background)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(10.0))
                .child(icon_svg(ICON_TERMINAL, 28.0, theme.gutter_foreground))
                .child(
                    div()
                        .text_size(px(13.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground.alpha(0.7))
                        .child("No Terminals Open"),
                )
                .child(
                    div()
                        .id("term-empty-new")
                        .px(px(12.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(theme.accent.alpha(0.2))
                        .hover(|s| s.bg(theme.accent.alpha(0.3)))
                        .cursor(CursorStyle::PointingHand)
                        .text_size(px(12.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.accent)
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, window, cx| {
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
            let search_focus = tab.search_focus.clone();
            let is_focused = input_focus.is_focused(window);
            return render_block_terminal(
                tab_id,
                &tab.block_session,
                &tab.block_view_state,
                theme,
                &input_focus,
                is_focused,
                &search_focus,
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
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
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
                    if let Some(tab) = this.active_tab_mut()
                        && tab
                            .block_view_state
                            .handle_key_down(ev, &mut tab.block_session, cx)
                    {
                        if ev.keystroke.modifiers.platform && ev.keystroke.key == "f" {
                            let sf = tab.search_focus.clone();
                            window.focus(&sf, cx);
                        } else if ev.keystroke.key == "enter" && !ev.keystroke.modifiers.shift {
                            tab.block_view_state.scroll_to_bottom();
                        }
                        handled_tab = Some(tab.id);
                    }
                    if let Some(id) = handled_tab {
                        this.prune_slots_if_empty(id, cx);
                        cx.notify();
                    }
                },
                |this, ev, window, cx| {
                    if let Some(tab) = this.active_tab_mut()
                        && tab
                            .block_view_state
                            .handle_search_key_down(ev, &tab.block_session, cx)
                    {
                        if !tab.block_view_state.scroll_state.search_open {
                            let inf = tab.input_focus.clone();
                            window.focus(&inf, cx);
                        }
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
                            let inf = tab.input_focus.clone();
                            window.focus(&inf, cx);
                        }
                        SearchAction::FocusSearch => {
                            let sf = tab.search_focus.clone();
                            window.focus(&sf, cx);
                        }
                    }
                    cx.notify();
                },
                |this, action, _, cx| {
                    let Some(tab) = this.active_tab_mut() else {
                        return;
                    };
                    let tab_id = tab.id;
                    match action {
                        FolderMenuAction::ToggleMenu => {
                            let cwd = tab.block_session.current_directory.clone();
                            tab.block_view_state.toggle_folder_menu(&cwd);
                            cx.notify();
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
                            let _ = std::process::Command::new("open").arg(&cwd).spawn();
                            cx.notify();
                        }
                        FolderMenuAction::CopyPath => {
                            let path = tab.block_session.current_directory.display().to_string();
                            tab.block_view_state.folder_menu_open = false;
                            tab.block_view_state.folder_submenu = None;
                            cx.write_to_clipboard(ClipboardItem::new_string(path));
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
                            if let Some(home) = std::env::var_os("HOME") {
                                tab.block_session
                                    .change_directory(std::path::Path::new(&home));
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
                if ks.modifiers.platform {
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
                                paste_from_clipboard(&tab.interactive_screen, pty, cx);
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
                        _ => return,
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
                let delta = ev.delta.pixel_delta(px(line_h));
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
                this.flash_scrollbar(true, cx);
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
