use std::sync::Arc;
use std::time::Duration;

use gpui::{AppContext as _, Focusable as _};

use crate::block_view::CompletionSource;
use crate::completion::native_matches_to_result;

use super::{
    BlockTerminalSession, BlockViewState, Context, FocusHandle, InteractivePtyBackend,
    InteractiveState, PathBuf, PtyEvent, PtySession, RemotePtyConnector, TerminalCommandSpec,
    TerminalDisplayMode, TerminalInlineQuoteSlot, TerminalOptions, TerminalPanel, TerminalScreen,
    TextInput, folder_display_name, next_tab_id,
};

const NATIVE_COMPLETION_TIMEOUT: Duration = Duration::from_millis(450);

/// A single terminal tab owning both a persistent `MultiBuffer` session and an Interactive PTY.
pub struct TerminalTab {
    pub id: u64,
    pub custom_title: Option<String>,
    pub display_mode: TerminalDisplayMode,
    pub block_session: BlockTerminalSession,
    pub block_view_state: BlockViewState,
    pub input_focus: FocusHandle,
    pub search_input: gpui::Entity<TextInput>,
    pub search_focus: FocusHandle,
    #[expect(dead_code, reason = "kept alive for search input sync subscription")]
    search_sub: gpui::Subscription,
    pub interactive_focus: FocusHandle,

    pub interactive_pty: Option<Arc<dyn InteractivePtyBackend>>,
    pub interactive_rx: Option<async_channel::Receiver<PtyEvent>>,
    pub interactive_screen: TerminalScreen,
    pub interactive_parser: vte::Parser,
    pub interactive_state: InteractiveState,
    pub interactive_running: bool,
    pub interactive_exit_code: Option<i32>,
    pub inline_quote_slots: Vec<TerminalInlineQuoteSlot>,
    pub shell_override: Option<String>,
    pub command_override: Option<TerminalCommandSpec>,
    pub remote_pty_connector: Option<Arc<dyn RemotePtyConnector>>,
    pub(super) pending_remote_pty_id: Option<String>,
    pub display_cwd: Option<String>,
    pub(super) block_session_started: bool,
    pub(super) interactive_generation: u64,
    sync_flush_generation: u64,
}

impl Drop for TerminalTab {
    fn drop(&mut self) {
        // Detach rather than kill on drop so closing the window preserves persistent remote PTYs.
        if let Some(pty) = self.interactive_pty.take() {
            pty.detach();
        }
    }
}

impl std::fmt::Debug for TerminalTab {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TerminalTab")
            .field("id", &self.id)
            .field("display_mode", &self.display_mode)
            .finish_non_exhaustive()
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
        Self::new_with_options_inner(working_dir, options, true, None, true, cx)
    }

    pub(super) fn new_headless(
        working_dir: PathBuf,
        options: &TerminalOptions,
        cx: &mut Context<TerminalPanel>,
    ) -> Self {
        Self::new_with_options_inner(working_dir, options, false, None, true, cx)
    }

    pub(super) fn new_with_remote_pty(
        working_dir: PathBuf,
        options: &TerminalOptions,
        remote_pty_id: Option<String>,
        custom_title: Option<String>,
        spawn_pty: bool,
        cx: &mut Context<TerminalPanel>,
    ) -> Self {
        let mut tab =
            Self::new_with_options_inner(working_dir, options, spawn_pty, remote_pty_id, false, cx);
        tab.custom_title = custom_title;
        tab
    }

    fn new_with_options_inner(
        working_dir: PathBuf,
        options: &TerminalOptions,
        spawn_pty: bool,
        pending_remote_pty_id: Option<String>,
        allow_defer_remote_spawn: bool,
        cx: &mut Context<TerminalPanel>,
    ) -> Self {
        let id = next_tab_id();
        let is_remote = options.is_remote();
        let display_mode = if is_remote {
            TerminalDisplayMode::Interactive
        } else {
            options.default_display_mode
        };
        let block_session_started = spawn_pty && !is_remote;
        let block_session = if block_session_started {
            let session = BlockTerminalSession::new_with_shell(working_dir, options.shell.clone());
            let rx = session.event_rx.clone();
            Self::spawn_block_listener(id, rx, cx);
            session
        } else {
            BlockTerminalSession::new_headless(working_dir)
        };

        let mut interactive_state = InteractiveState::default();
        let mut block_view_state = BlockViewState::default();
        if options.font_size.is_finite() {
            let clamped = options.font_size.clamp(6.0, 48.0);
            interactive_state.font_size = clamped;
            block_view_state.scroll_state.font_size = clamped;
        }
        interactive_state.font_weight = options.font_weight;
        block_view_state.scroll_state.font_weight = options.font_weight;

        let search_input =
            cx.new(|cx| TextInput::new("Find in terminal...", cx).with_compact(true));
        let search_focus = search_input.focus_handle(cx);
        let search_sub = cx.observe(&search_input, move |panel, input, cx| {
            let query = input.read(cx).value().to_owned();
            if let Some(tab) = panel.tabs.iter_mut().find(|t| t.id == id)
                && tab.block_view_state.scroll_state.search_open
                && tab.block_view_state.scroll_state.search_query != query
            {
                tab.block_view_state.scroll_state.search_query = query;
                tab.block_view_state
                    .refresh_search_and_scroll(&tab.block_session);
                cx.notify();
            }
        });

        let mut tab = Self {
            id,
            custom_title: None,
            display_mode,
            block_session,
            block_view_state,
            input_focus: cx.focus_handle(),
            search_input,
            search_focus,
            search_sub,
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
            command_override: options.command_override.clone(),
            remote_pty_connector: options.remote_pty_connector.clone(),
            pending_remote_pty_id,
            display_cwd: options.display_cwd.clone(),
            block_session_started,
            interactive_generation: 0,
            sync_flush_generation: 0,
        };
        let defer_spawn = allow_defer_remote_spawn && options.defer_initial_remote_spawn;
        if spawn_pty && tab.display_mode == TerminalDisplayMode::Interactive && !defer_spawn {
            tab.ensure_interactive_started(cx);
        }
        tab
    }

    pub(super) fn spawn_completion_timeout(
        tab_id: u64,
        req_id: u64,
        cx: &mut Context<TerminalPanel>,
    ) {
        let timer = cx.background_executor().timer(NATIVE_COMPLETION_TIMEOUT);
        cx.spawn(async move |weak, cx| {
            timer.await;
            let _ = weak.update(cx, |panel, cx| {
                if let Some(tab) = panel.tabs.iter_mut().find(|t| t.id == tab_id)
                    && tab
                        .block_view_state
                        .pending_native_completion
                        .as_ref()
                        .is_some_and(|p| p.request_id == req_id)
                {
                    tab.block_view_state.pending_native_completion = None;
                    tab.block_view_state
                        .perform_local_tab_completion(&tab.block_session);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn spawn_block_listener(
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
                        let completion_batches: Vec<_> =
                            tab.block_session.take_native_completion_batches().collect();
                        for cbatch in completion_batches {
                            let cursor = tab
                                .block_view_state
                                .cursor_pos
                                .min(tab.block_view_state.input_text.len());
                            let matches_pending = tab
                                .block_view_state
                                .pending_native_completion
                                .as_ref()
                                .is_some_and(|p| {
                                    p.request_id == cbatch.request_id
                                        && p.input_snapshot == tab.block_view_state.input_text
                                        && p.cursor_pos == cursor
                                });
                            if matches_pending {
                                tab.block_view_state.pending_native_completion = None;
                                let result = native_matches_to_result(
                                    cbatch.items,
                                    &tab.block_view_state.input_text,
                                    cursor,
                                    &tab.block_session.current_directory,
                                    tab.block_session.shell_kind(),
                                );
                                if result.items.is_empty() {
                                    tab.block_view_state
                                        .perform_local_tab_completion(&tab.block_session);
                                } else {
                                    tab.block_view_state
                                        .apply_completion_result(result, CompletionSource::Native);
                                }
                                changed = true;
                            }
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

    pub(super) fn is_remote_tab(&self) -> bool {
        self.remote_pty_connector.is_some() || self.command_override.is_some()
    }

    pub fn remote_pty_id(&self) -> Option<String> {
        self.interactive_pty
            .as_ref()
            .and_then(|p| p.remote_pty_id())
            .or_else(|| self.pending_remote_pty_id.clone())
    }

    pub(super) fn ensure_interactive_started(&mut self, cx: &mut Context<TerminalPanel>) {
        if self.interactive_pty.is_some() && self.interactive_running {
            return;
        }
        let (tx, rx) = async_channel::unbounded();
        let cols = u16::try_from(self.interactive_screen.cols).unwrap_or(100);
        let rows = u16::try_from(self.interactive_screen.rows).unwrap_or(30);

        let pty_res: Result<Arc<dyn InteractivePtyBackend>, String> =
            if let Some(ref connector) = self.remote_pty_connector {
                connector.open_pty(
                    cols,
                    rows,
                    self.shell_override.as_deref(),
                    self.pending_remote_pty_id.as_deref(),
                    tx,
                )
            } else {
                PtySession::spawn_with_command_spec(
                    &self.block_session.current_directory,
                    cols,
                    rows,
                    tx,
                    &[],
                    self.shell_override.as_deref(),
                    self.command_override.as_ref(),
                )
                .map(|p| Arc::new(p) as Arc<dyn InteractivePtyBackend>)
            };

        if let Ok(pty) = pty_res {
            let tab_id = self.id;
            self.interactive_generation = self.interactive_generation.wrapping_add(1);
            let pty_gen = self.interactive_generation;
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
                    let mut stale = false;
                    let updated = weak.update(cx, |panel, cx| {
                        let Some(tab) = panel.tabs.iter_mut().find(|t| t.id == tab_id) else {
                            stale = true;
                            return;
                        };
                        if tab.interactive_generation != pty_gen {
                            stale = true;
                            return;
                        }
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
                                PtyEvent::ResetScreen => {
                                    let cols = tab.interactive_screen.cols;
                                    let rows = tab.interactive_screen.rows;
                                    tab.interactive_screen = TerminalScreen::new(cols, rows);
                                    tab.interactive_parser = vte::Parser::new();
                                    tab.interactive_state.scroll_offset = 0;
                                    tab.interactive_state.row_shape_cache.borrow_mut().clear();
                                    had_output = true;
                                }
                                PtyEvent::Exited(code) => {
                                    tab.interactive_running = false;
                                    tab.interactive_exit_code = code;
                                    exited = true;
                                }
                            }
                        }
                        if exited || (had_output && !tab.interactive_screen.synchronized_output) {
                            tab.sync_flush_generation = tab.sync_flush_generation.wrapping_add(1);
                            cx.notify();
                        } else if had_output && tab.interactive_screen.synchronized_output {
                            tab.sync_flush_generation = tab.sync_flush_generation.wrapping_add(1);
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
                    });
                    if updated.is_err() || stale {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    pub(super) fn ensure_block_session_started(
        &mut self,
        working_dir: PathBuf,
        cx: &mut Context<TerminalPanel>,
    ) {
        if self.block_session_started {
            return;
        }
        let session =
            BlockTerminalSession::new_with_shell(working_dir, self.shell_override.clone());
        let rx = session.event_rx.clone();
        Self::spawn_block_listener(self.id, rx, cx);
        self.block_session = session;
        self.block_session_started = true;
    }

    pub(super) fn stop_interactive(&mut self) {
        self.stop_interactive_inner(false);
    }

    pub(super) fn kill_interactive(&mut self) {
        self.stop_interactive_inner(true);
    }

    fn stop_interactive_inner(&mut self, kill_remote: bool) {
        self.interactive_generation = self.interactive_generation.wrapping_add(1);
        self.sync_flush_generation = self.sync_flush_generation.wrapping_add(1);
        if let Some(pty) = self.interactive_pty.take() {
            if kill_remote {
                pty.kill();
            } else {
                pty.detach();
            }
        }
        if kill_remote {
            self.pending_remote_pty_id = None;
        }
        self.interactive_rx = None;
        self.interactive_running = false;
        self.interactive_exit_code = None;
        let cols = self.interactive_screen.cols;
        let rows = self.interactive_screen.rows;
        self.interactive_screen = TerminalScreen::new(cols, rows);
        self.interactive_parser = vte::Parser::new();
        self.interactive_state.scroll_offset = 0;
        self.interactive_state.selection_anchor = None;
        self.interactive_state.selection_head = None;
        self.interactive_state.is_selecting = false;
        self.interactive_state.pressed_button = None;
        self.interactive_state.scroll_remainder_px = 0.0;
        self.interactive_state.row_shape_cache.borrow_mut().clear();
    }

    pub fn restart_interactive(&mut self, cx: &mut Context<TerminalPanel>) {
        self.kill_interactive();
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
        if let Some(ref remote) = self.display_cwd {
            let trimmed = remote.trim();
            if !trimmed.is_empty() {
                return folder_display_name(std::path::Path::new(trimmed));
            }
        }
        folder_display_name(&self.block_session.current_directory)
    }
}
