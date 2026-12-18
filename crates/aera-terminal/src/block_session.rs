//! Persistent shell session that executes commands into collapsible `MultiBuffer` blocks.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crate::ansi::{AnsiOutputParser, BlockLine};
use crate::completion::warm_path_cache_async;
use crate::pty::{PtyEvent, PtySession};
use crate::screen::TerminalScreen;
use crate::shell::{NativeCompletionBatch, Osc9280Parser, ShellKind};

pub const MAX_TERMINAL_BLOCKS: usize = 200;
pub const MAX_BLOCK_LINES: usize = 50_000;
pub const MAX_SESSION_LINES: usize = 100_000;
pub const MAX_COMMAND_HISTORY: usize = 1_000;

static NEXT_BLOCK_ID: AtomicU64 = AtomicU64::new(1);

fn next_block_id() -> u64 {
    NEXT_BLOCK_ID.fetch_add(1, Ordering::Relaxed)
}

/// Execution status of a [`TerminalBlock`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockStatus {
    Running,
    Success,
    Failure,
    Cancelled,
}

/// A single command execution block in `MultiBuffer` mode.
#[derive(Clone, Debug)]
pub struct TerminalBlock {
    pub id: u64,
    pub command: String,
    pub working_directory: PathBuf,
    pub git_branch: Option<String>,
    pub start_time: Instant,
    pub end_time: Option<Instant>,
    pub exit_code: Option<i32>,
    pub status: BlockStatus,
    pub lines: VecDeque<BlockLine>,
    pub version: u64,
    pub is_collapsed: bool,
    pub is_alternate_buffer: bool,
}

impl TerminalBlock {
    pub fn duration_string(&self) -> String {
        let elapsed = self
            .end_time
            .unwrap_or_else(Instant::now)
            .duration_since(self.start_time);
        let secs = elapsed.as_secs_f64();
        if secs < 1.0 {
            format!("{}ms", elapsed.as_millis())
        } else if secs < 60.0 {
            format!("{secs:.1}s")
        } else {
            let mins = elapsed.as_secs() / 60;
            let rem = elapsed.as_secs() % 60;
            format!("{mins}m {rem}s")
        }
    }

    pub fn folder_display_name(&self) -> String {
        folder_display_name(&self.working_directory)
    }

    pub fn header_display_command(&self) -> String {
        if self.command.contains('\n') {
            self.command
                .lines()
                .map(str::trim)
                .collect::<Vec<_>>()
                .join(" ↵ ")
        } else {
            self.command.clone()
        }
    }

    pub fn plain_output(&self) -> String {
        self.lines
            .iter()
            .map(|l| l.raw_text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub fn folder_display_name(path: &Path) -> String {
    if let Some(home) = aera_ui::home_dir()
        && path == home
    {
        return "~".to_owned();
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .map_or_else(|| path.display().to_string(), ToOwned::to_owned)
}

fn resolve_git_branch(dir: &Path) -> Option<String> {
    let mut cmd = Command::new("git");
    aera_ui::hide_console_window(&mut cmd);
    let out = cmd
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(dir)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if branch.is_empty() {
        None
    } else {
        Some(branch)
    }
}

/// Decodes streaming byte chunks into valid UTF-8 strings without corrupting
/// multi-byte characters split across chunk boundaries.
#[derive(Clone, Debug, Default)]
pub struct Utf8ChunkDecoder {
    pending: Vec<u8>,
}

impl Utf8ChunkDecoder {
    pub fn push_bytes(&mut self, bytes: &[u8]) -> String {
        let mut combined;
        let slice = if self.pending.is_empty() {
            bytes
        } else {
            combined = std::mem::take(&mut self.pending);
            combined.extend_from_slice(bytes);
            combined.as_slice()
        };

        let mut out = String::with_capacity(slice.len());
        let mut rest = slice;
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0
                        && let Ok(valid) = std::str::from_utf8(&rest[..valid_up_to])
                    {
                        out.push_str(valid);
                    }
                    if let Some(invalid_len) = err.error_len() {
                        out.push('\u{FFFD}');
                        rest = &rest[valid_up_to + invalid_len..];
                    } else {
                        self.pending.extend_from_slice(&rest[valid_up_to..]);
                        break;
                    }
                }
            }
        }
        out
    }
}

/// Manages a persistent shell PTY and streams output into [`TerminalBlock`]s.
pub struct BlockTerminalSession {
    pub blocks: Vec<TerminalBlock>,
    pub current_directory: PathBuf,
    pub git_branch: Option<String>,
    pub is_process_running: bool,
    pub command_history: Vec<String>,
    pub is_alternate_buffer_active: bool,
    pub alt_screen: TerminalScreen,

    pty: Option<PtySession>,
    headless: bool,
    shell_override: Option<String>,
    shell_kind: ShellKind,
    pub event_rx: async_channel::Receiver<PtyEvent>,
    event_tx: async_channel::Sender<PtyEvent>,

    prompt_marker: String,
    start_marker: String,
    pub is_shell_ready: bool,
    has_seen_start_marker: bool,
    active_block_id: Option<u64>,
    pending_commands: VecDeque<(u64, String)>,
    utf8_decoder: Utf8ChunkDecoder,
    stream_buffer: String,
    output_parser: AnsiOutputParser,
    alt_vte_parser: vte::Parser,
    alt_scan_budget: usize,
    osc_parser: Osc9280Parser,
    ready_completion_batches: VecDeque<NativeCompletionBatch>,
    next_completion_req_id: u64,
}

impl std::fmt::Debug for BlockTerminalSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BlockTerminalSession")
            .field("blocks", &self.blocks.len())
            .field("current_directory", &self.current_directory)
            .field("shell_kind", &self.shell_kind)
            .field("is_process_running", &self.is_process_running)
            .finish_non_exhaustive()
    }
}

impl BlockTerminalSession {
    pub fn new(working_dir: PathBuf) -> Self {
        Self::new_with_shell(working_dir, None)
    }

    pub fn new_with_shell(working_dir: PathBuf, shell_override: Option<String>) -> Self {
        warm_path_cache_async();
        let (event_tx, event_rx) = async_channel::unbounded();
        let token = next_block_id();
        let prompt_marker = format!("__AERA_PROMPT_{token}__");
        let start_marker = format!("__AERA_START_{token}__");
        let git_branch = resolve_git_branch(&working_dir);
        let (_, shell_kind) = ShellKind::resolve_shell(shell_override.as_deref());

        let mut alt_screen = TerminalScreen::new(100, 30);
        alt_screen.max_scrollback = 0;

        let mut session = Self {
            blocks: Vec::new(),
            current_directory: working_dir,
            git_branch,
            is_process_running: false,
            command_history: Vec::new(),
            is_alternate_buffer_active: false,
            alt_screen,
            pty: None,
            headless: false,
            shell_override,
            shell_kind,
            event_rx,
            event_tx,
            prompt_marker,
            start_marker,
            is_shell_ready: false,
            has_seen_start_marker: false,
            active_block_id: None,
            pending_commands: VecDeque::new(),
            utf8_decoder: Utf8ChunkDecoder::default(),
            stream_buffer: String::new(),
            output_parser: AnsiOutputParser::new(),
            alt_vte_parser: vte::Parser::new(),
            alt_scan_budget: 0,
            osc_parser: Osc9280Parser::default(),
            ready_completion_batches: VecDeque::new(),
            next_completion_req_id: 0,
        };
        session.start_shell();
        session
    }

    /// Creates a session without spawning a background PTY shell (for deterministic tests).
    pub fn new_headless(working_dir: PathBuf) -> Self {
        let (event_tx, event_rx) = async_channel::unbounded();
        let token = next_block_id();
        let mut alt_screen = TerminalScreen::new(100, 30);
        alt_screen.max_scrollback = 0;
        Self {
            blocks: Vec::new(),
            current_directory: working_dir,
            git_branch: None,
            is_process_running: false,
            command_history: Vec::new(),
            is_alternate_buffer_active: false,
            alt_screen,
            pty: None,
            headless: true,
            shell_override: None,
            shell_kind: ShellKind::default(),
            event_rx,
            event_tx,
            prompt_marker: format!("__AERA_PROMPT_{token}__"),
            start_marker: format!("__AERA_START_{token}__"),
            is_shell_ready: false,
            has_seen_start_marker: false,
            active_block_id: None,
            pending_commands: VecDeque::new(),
            utf8_decoder: Utf8ChunkDecoder::default(),
            stream_buffer: String::new(),
            output_parser: AnsiOutputParser::new(),
            alt_vte_parser: vte::Parser::new(),
            alt_scan_budget: 0,
            osc_parser: Osc9280Parser::default(),
            ready_completion_batches: VecDeque::new(),
            next_completion_req_id: 0,
        }
    }

    pub fn markers(&self) -> (&str, &str) {
        (&self.start_marker, &self.prompt_marker)
    }

    #[cfg(all(test, windows))]
    pub(crate) const fn has_pty(&self) -> bool {
        self.pty.is_some()
    }

    pub const fn shell_kind(&self) -> ShellKind {
        self.shell_kind
    }

    pub fn set_shell_override(&mut self, shell_override: Option<String>) {
        self.shell_override = shell_override;
        let (_, kind) = ShellKind::resolve_shell(self.shell_override.as_deref());
        self.shell_kind = kind;
    }

    pub fn start_shell(&mut self) {
        self.pty = None;
        self.is_shell_ready = false;
        self.has_seen_start_marker = false;
        self.stream_buffer.clear();
        self.is_alternate_buffer_active = false;
        self.osc_parser.reset();
        self.ready_completion_batches.clear();

        #[cfg(unix)]
        let extra_env = [("PAGER", "cat"), ("GIT_PAGER", "cat")];
        #[cfg(not(unix))]
        let extra_env = [("GIT_PAGER", "cat")];

        let pty = PtySession::spawn_with_shell_and_env(
            &self.current_directory,
            100,
            30,
            self.event_tx.clone(),
            &extra_env,
            self.shell_override.as_deref(),
        );
        if let Ok(pty) = pty {
            self.shell_kind = pty.shell_kind();
            let init_script = self
                .shell_kind
                .init_script(&self.start_marker, &self.prompt_marker);
            pty.write_str(&init_script);
            self.pty = Some(pty);
        }
    }

    pub fn restart(&mut self) {
        self.finish_active_block(Some(130), BlockStatus::Cancelled);
        self.pending_commands.clear();
        if self.headless {
            self.is_shell_ready = false;
            self.has_seen_start_marker = false;
            self.stream_buffer.clear();
            self.is_alternate_buffer_active = false;
            self.osc_parser.reset();
            self.ready_completion_batches.clear();
        } else {
            self.start_shell();
        }
    }

    pub fn clear(&mut self) {
        self.blocks.clear();
    }

    pub fn cancel_running(&mut self) {
        if let Some(pty) = &self.pty {
            pty.send_interrupt();
        }
        self.finish_active_block(Some(130), BlockStatus::Cancelled);
    }

    pub fn change_directory(&mut self, dir: &Path) {
        if !dir.is_dir() {
            return;
        }
        let canonical = aera_ui::canonicalize_path(dir).unwrap_or_else(|_| dir.to_path_buf());
        if let Some(pty) = &self.pty {
            let cmd = self.shell_kind.format_cd_command(&canonical);
            pty.write_str(&cmd);
        }
        self.current_directory = canonical;
        self.git_branch = resolve_git_branch(&self.current_directory);
    }

    /// Requests native shell completions via `OSC 9280` when idle, returning the request id.
    pub fn request_native_completions(&mut self, command_line: &str) -> Option<u64> {
        if !self.is_shell_ready
            || self.is_process_running
            || !self.shell_kind.supports_native_completion()
        {
            return None;
        }
        let pty = self.pty.as_ref()?;
        self.next_completion_req_id = self.next_completion_req_id.wrapping_add(1).max(1);
        let req_id = self.next_completion_req_id;
        let invocation = self
            .shell_kind
            .format_complete_invocation(req_id, command_line)?;
        pty.write_str(&invocation);
        Some(req_id)
    }

    /// Drains any completed native `OSC 9280` completion batches parsed from PTY output.
    pub fn take_native_completion_batches(
        &mut self,
    ) -> impl Iterator<Item = NativeCompletionBatch> + '_ {
        self.ready_completion_batches.drain(..)
    }

    pub fn send_raw_bytes(&self, bytes: &[u8]) {
        if let Some(pty) = &self.pty {
            pty.write_bytes(bytes);
        }
    }

    pub fn resize_pty(&mut self, cols: u16, rows: u16) {
        self.alt_screen.resize(usize::from(cols), usize::from(rows));
        if let Some(pty) = &self.pty {
            pty.resize(cols, rows);
        }
    }

    pub fn execute(&mut self, command: &str) {
        let trimmed = command.trim();
        let eol = self.shell_kind.line_ending();
        if trimmed.is_empty() {
            if self.is_process_running
                && let Some(pty) = &self.pty
            {
                pty.write_str(eol);
            }
            return;
        }

        if self.is_process_running {
            if let Some(pty) = &self.pty {
                pty.write_str(&format!("{command}{eol}"));
            }
            return;
        }

        if trimmed == "clear" {
            self.clear();
            return;
        }

        if self.command_history.last().map(String::as_str) != Some(trimmed) {
            if self.command_history.len() >= MAX_COMMAND_HISTORY {
                let excess = self.command_history.len() - MAX_COMMAND_HISTORY + 1;
                self.command_history.drain(..excess);
            }
            self.command_history.push(trimmed.to_owned());
        }

        let block_id = next_block_id();
        let block = TerminalBlock {
            id: block_id,
            command: trimmed.to_owned(),
            working_directory: self.current_directory.clone(),
            git_branch: self.git_branch.clone(),
            start_time: Instant::now(),
            end_time: None,
            exit_code: None,
            status: BlockStatus::Running,
            lines: VecDeque::new(),
            version: 0,
            is_collapsed: false,
            is_alternate_buffer: false,
        };
        if self.blocks.len() >= MAX_TERMINAL_BLOCKS {
            let excess = self.blocks.len() - MAX_TERMINAL_BLOCKS + 1;
            self.blocks.drain(..excess);
        }
        self.blocks.push(block);

        if self.is_shell_ready && self.active_block_id.is_none() {
            self.dispatch_command(block_id, trimmed);
        } else {
            self.pending_commands
                .push_back((block_id, trimmed.to_owned()));
        }
    }

    fn dispatch_command(&mut self, block_id: u64, command: &str) {
        self.active_block_id = Some(block_id);
        self.is_process_running = true;
        self.has_seen_start_marker = false;
        self.output_parser.reset();
        if let Some(pty) = &self.pty {
            let formatted = self.shell_kind.format_command(command);
            pty.write_str(&formatted);
        }
    }

    /// Processes a [`PtyEvent`] and returns `true` if UI state changed.
    pub fn handle_pty_event(&mut self, event: PtyEvent) -> bool {
        match event {
            PtyEvent::Output(bytes) => {
                let was_alt = self.is_alternate_buffer_active;
                if bytes.contains(&0x1b) {
                    self.alt_scan_budget = 16;
                }
                if was_alt || self.alt_scan_budget > 0 {
                    self.alt_vte_parser.advance(&mut self.alt_screen, &bytes);
                    if !self.alt_screen.pending_responses.is_empty()
                        && let Some(pty) = &self.pty
                    {
                        for resp in self.alt_screen.drain_responses() {
                            pty.write_bytes(&resp);
                        }
                    }
                    if !bytes.contains(&0x1b) {
                        self.alt_scan_budget = self.alt_scan_budget.saturating_sub(bytes.len());
                    }
                }
                let alt_now = self.alt_screen.is_alternate_buffer;
                if alt_now != was_alt {
                    self.is_alternate_buffer_active = alt_now;
                    if let Some(id) = self.active_block_id
                        && let Some(block) = Self::block_mut_by_id(&mut self.blocks, id)
                    {
                        block.is_alternate_buffer = alt_now;
                    }
                }

                let raw_text = self.utf8_decoder.push_bytes(&bytes);
                let mut batches = Vec::new();
                let cleaned_cow = self.osc_parser.filter_chunk(&raw_text, &mut batches);
                let got_completions = !batches.is_empty();
                if got_completions {
                    self.ready_completion_batches.extend(batches);
                }
                let text = cleaned_cow.as_ref();

                if self.is_alternate_buffer_active {
                    if !was_alt && !text.is_empty() {
                        // Entering alternate screen: process any prefix (e.g. start_marker) before the enter sequence.
                        let enter_idx = ["\x1b[?1049h", "\x1b[?1047h", "\x1b[?47h"]
                            .iter()
                            .filter_map(|seq| text.find(seq))
                            .min()
                            .unwrap_or(text.len());
                        if enter_idx > 0 {
                            self.process_output_chunk(&text[..enter_idx]);
                        }
                    }
                    // Keep only a rolling tail so a split prompt_marker is still detected
                    // without feeding full-screen TUI frames into the block output parser.
                    if !text.is_empty() {
                        self.stream_buffer.push_str(text);
                        if let Some(prompt_pos) = self.stream_buffer.find(&self.prompt_marker) {
                            self.stream_buffer.drain(..prompt_pos);
                            let tail = std::mem::take(&mut self.stream_buffer);
                            self.process_output_chunk(&tail);
                        } else {
                            let keep = self.prompt_marker.len().saturating_sub(1);
                            if self.stream_buffer.len() > keep {
                                let cut = self.floor_char_boundary(self.stream_buffer.len() - keep);
                                self.stream_buffer.drain(..cut);
                            }
                        }
                    }
                    return true;
                }
                if !text.is_empty() {
                    if was_alt {
                        // Just exited alternate screen; strip any leading TUI bytes before exit seq.
                        let after_exit = ["\x1b[?1049l", "\x1b[?1047l", "\x1b[?47l"]
                            .iter()
                            .filter_map(|seq| text.rfind(seq).map(|i| i + seq.len()))
                            .max()
                            .unwrap_or(0);
                        self.stream_buffer.clear();
                        if after_exit < text.len() {
                            self.process_output_chunk(&text[after_exit..]);
                        }
                    } else {
                        self.process_output_chunk(text);
                    }
                }
                true
            }
            PtyEvent::ResetScreen => false,
            PtyEvent::Exited(code) => {
                self.finish_active_block(code, BlockStatus::Failure);
                self.is_shell_ready = false;
                self.is_alternate_buffer_active = false;
                true
            }
        }
    }

    fn process_output_chunk(&mut self, chunk: &str) {
        self.stream_buffer.push_str(chunk);

        loop {
            if let Some(start_pos) = self.stream_buffer.find(&self.start_marker) {
                let after = start_pos + self.start_marker.len();
                let rest = &self.stream_buffer[after..];
                if rest.is_empty() || rest == "\r" {
                    // Wait for the trailing `\r\n` or `\n` printed by `__aera_preexec`.
                    self.stream_buffer.drain(..start_pos);
                    break;
                }
                let skip = if rest.starts_with("\r\n") {
                    2
                } else {
                    usize::from(rest.starts_with('\n'))
                };
                self.stream_buffer.drain(..after + skip);
                self.has_seen_start_marker = true;
                continue;
            }

            if let Some(prompt_pos) = self.stream_buffer.find(&self.prompt_marker) {
                let mut before = self.stream_buffer[..prompt_pos].to_owned();
                if let Some(stripped) = before
                    .strip_suffix("\r\n")
                    .or_else(|| before.strip_suffix('\n'))
                {
                    before.truncate(stripped.len());
                }
                if self.is_shell_ready && self.has_seen_start_marker && !before.is_empty() {
                    self.append_to_active_block(&before);
                }

                let after_marker = prompt_pos + self.prompt_marker.len();
                if let Some(newline_rel) = self.stream_buffer[after_marker..].find('\n') {
                    let meta =
                        self.stream_buffer[after_marker..after_marker + newline_rel].to_owned();
                    self.stream_buffer.drain(..=(after_marker + newline_rel));
                    self.handle_prompt_meta(&meta);
                    continue;
                }
                // Wait for newline after prompt marker.
                self.stream_buffer.drain(..prompt_pos);
                break;
            }

            // Flush everything up to any partial prefix of start/prompt markers at the tail.
            let safe_end = self.safe_flush_end_index();
            if safe_end > 0 {
                let ready: String = self.stream_buffer.drain(..safe_end).collect();
                if self.is_shell_ready && self.has_seen_start_marker {
                    self.append_to_active_block(&ready);
                }
            }
            if self.stream_buffer.is_empty() && self.stream_buffer.capacity() > 64 * 1024 {
                self.stream_buffer.shrink_to(4096);
            }
            break;
        }
    }

    fn safe_flush_end_index(&self) -> usize {
        if self.stream_buffer.is_empty()
            || matches!(self.stream_buffer.as_str(), "\r" | "\n" | "\r\n")
        {
            return 0;
        }
        let mut safe_end = self.stream_buffer.len();
        for marker in [&self.prompt_marker, &self.start_marker] {
            let max_overlap = marker.len().min(self.stream_buffer.len());
            let tail_start = self.floor_char_boundary(self.stream_buffer.len() - max_overlap);
            for (rel_idx, _) in self.stream_buffer[tail_start..].char_indices() {
                let idx = tail_start + rel_idx;
                let suffix = &self.stream_buffer[idx..];
                if marker.starts_with(suffix) {
                    safe_end = safe_end.min(idx);
                    break;
                }
            }
        }
        safe_end
    }

    fn floor_char_boundary(&self, mut idx: usize) -> usize {
        idx = idx.min(self.stream_buffer.len());
        while idx > 0 && !self.stream_buffer.is_char_boundary(idx) {
            idx -= 1;
        }
        idx
    }

    fn handle_prompt_meta(&mut self, meta: &str) {
        // Format: :<exit_code>:<pwd> (ConPTY may inject trailing ANSI CSI/OSC codes before `\r\n`).
        let cleaned = strip_ansi_escapes(meta);
        let trimmed = cleaned.trim_start_matches(':').trim_end_matches('\r');
        let mut parts = trimmed.splitn(2, ':');
        let exit_code = parts.next().and_then(|s| s.trim().parse::<i32>().ok());
        if let Some(pwd) = parts.next().map(str::trim).filter(|s| !s.is_empty()) {
            let new_dir = PathBuf::from(pwd);
            if new_dir != self.current_directory {
                self.current_directory = new_dir;
                self.git_branch = resolve_git_branch(&self.current_directory);
            }
        }

        if self.is_shell_ready {
            let status = if exit_code.unwrap_or(0) == 0 {
                BlockStatus::Success
            } else {
                BlockStatus::Failure
            };
            self.finish_active_block(exit_code, status);
        } else {
            self.is_shell_ready = true;
        }

        if self.active_block_id.is_none()
            && let Some((next_id, next_cmd)) = self.pending_commands.pop_front()
        {
            self.dispatch_command(next_id, &next_cmd);
        }
    }

    #[inline]
    fn block_mut_by_id(blocks: &mut [TerminalBlock], id: u64) -> Option<&mut TerminalBlock> {
        if blocks.last().is_some_and(|b| b.id == id) {
            return blocks.last_mut();
        }
        blocks.iter_mut().rev().find(|b| b.id == id)
    }

    fn enforce_session_line_budget(&mut self, active_id: u64) {
        let mut total_lines: usize = self.blocks.iter().map(|b| b.lines.len()).sum();
        if total_lines <= MAX_SESSION_LINES {
            return;
        }
        let mut drop_count = 0usize;
        while total_lines > MAX_SESSION_LINES && drop_count + 1 < self.blocks.len() {
            if self.blocks[drop_count].id == active_id {
                break;
            }
            total_lines = total_lines.saturating_sub(self.blocks[drop_count].lines.len());
            drop_count += 1;
        }
        if drop_count > 0 {
            self.blocks.drain(..drop_count);
        }
    }

    fn append_to_active_block(&mut self, text: &str) {
        let Some(id) = self.active_block_id else {
            return;
        };
        self.output_parser.push_str(text);
        if let Some(block) = Self::block_mut_by_id(&mut self.blocks, id) {
            self.output_parser
                .sync_into_bounded(&mut block.lines, MAX_BLOCK_LINES);
            block.version = block.version.wrapping_add(1);
            self.enforce_session_line_budget(id);
        }
    }

    fn finish_active_block(&mut self, exit_code: Option<i32>, status: BlockStatus) {
        if let Some(id) = self.active_block_id.take()
            && let Some(block) = Self::block_mut_by_id(&mut self.blocks, id)
        {
            block.end_time = Some(Instant::now());
            block.exit_code = exit_code;
            block.status = status;
            block.is_alternate_buffer = false;
        }
        self.is_process_running = false;
        self.has_seen_start_marker = false;
        self.is_alternate_buffer_active = false;
    }
}

/// Strips ANSI CSI (`ESC [ ... final`), OSC (`ESC ] ... BEL/ST`), and 2-byte ESC sequences.
fn strip_ansi_escapes(input: &str) -> std::borrow::Cow<'_, str> {
    if !input.as_bytes().contains(&0x1b) {
        return std::borrow::Cow::Borrowed(input);
    }
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    let mut plain_start = 0;
    while i < bytes.len() {
        if bytes[i] != 0x1b {
            i += 1;
            continue;
        }
        out.push_str(&input[plain_start..i]);
        i += 1;
        if i >= bytes.len() {
            plain_start = i;
            break;
        }
        match bytes[i] {
            b'[' => {
                // CSI sequence: ASCII parameters + intermediates + final byte in 0x40..=0x7E.
                i += 1;
                while i < bytes.len() && bytes[i].is_ascii() && !(0x40..=0x7e).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() && bytes[i].is_ascii() {
                    i += 1;
                }
            }
            b']' => {
                // OSC sequence: terminated by BEL (0x07) or ST (`ESC \`).
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'\\' {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            b if b.is_ascii() => {
                i += 1;
            }
            _ => {}
        }
        plain_start = i;
    }
    if plain_start < input.len() {
        out.push_str(&input[plain_start..]);
    }
    std::borrow::Cow::Owned(out)
}
