use std::time::Duration;

use agent_client_protocol::v1::schema::{
    CompactionStatus, CompactionSummaryChunk, CompactionUpdate, ContentBlock, ContentChunk, Diff,
    Notice, NoticeSeverity, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, SessionId,
    SessionNotification, SessionUpdate, TextContent, ToolCall, ToolCallContent, ToolCallStatus,
    ToolCallUpdate, ToolCallUpdateFields, ToolKind, UsageUpdate,
};

use crate::model::{
    ChatSessionModel, ConfigOptionValue, ContextUsage, ListOp, SessionConfigOption,
};

pub(crate) fn default_mock_config_options() -> Vec<SessionConfigOption> {
    vec![
        SessionConfigOption {
            id: "model".to_string(),
            name: "Model".to_string(),
            category: "model".to_string(),
            current_value: "gemini-4-hydrogen".to_string(),
            options: vec![
                ConfigOptionValue {
                    value: "gemini-4-hydrogen".to_string(),
                    name: "Gemini 4 Hydrogen".to_string(),
                },
                ConfigOptionValue {
                    value: "claude-sonnet-5.5".to_string(),
                    name: "Claude Sonnet 5.5".to_string(),
                },
                ConfigOptionValue {
                    value: "mock-pro".to_string(),
                    name: "Mock Model (Pro)".to_string(),
                },
                ConfigOptionValue {
                    value: "mock-fast".to_string(),
                    name: "Mock Model (Fast)".to_string(),
                },
            ],
        },
        SessionConfigOption {
            id: "reasoning_effort".to_string(),
            name: "Thinking Level".to_string(),
            category: "reasoning".to_string(),
            current_value: "high".to_string(),
            options: vec![
                ConfigOptionValue {
                    value: "low".to_string(),
                    name: "Low".to_string(),
                },
                ConfigOptionValue {
                    value: "medium".to_string(),
                    name: "Medium".to_string(),
                },
                ConfigOptionValue {
                    value: "high".to_string(),
                    name: "High".to_string(),
                },
            ],
        },
        SessionConfigOption {
            id: "mode".to_string(),
            name: "Session Mode".to_string(),
            category: "mode".to_string(),
            current_value: "yolo".to_string(),
            options: vec![
                ConfigOptionValue {
                    value: "ask".to_string(),
                    name: "Ask".to_string(),
                },
                ConfigOptionValue {
                    value: "edit".to_string(),
                    name: "Edit".to_string(),
                },
                ConfigOptionValue {
                    value: "yolo".to_string(),
                    name: "YOLO".to_string(),
                },
            ],
        },
    ]
}

impl ChatSessionModel {
    pub fn new_demo() -> Self {
        let mut model = Self::default();
        model.session_id = SessionId::new("acp-mock-session-1");
        model.stress_batch = 3;
        model.config_options = default_mock_config_options();
        model.context_usage = Some(ContextUsage {
            used: 147_456,
            total: 204_800,
        });
        model.load_initial_demo();
        model
    }

    pub fn load_initial_demo(&mut self) -> ListOp {
        if self.session_id.0.is_empty() {
            self.session_id = SessionId::new("acp-mock-session-1");
        }
        let notifs = initial_mock_notifications(&self.session_id);
        for notif in notifs {
            let _ = self.apply_acp_notification(notif);
        }
        self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
        ListOp::Reset(self.items.len())
    }

    pub fn reset_demo(&mut self) -> ListOp {
        let _ = self.clear_for_replay();
        self.stress_batch = 3;
        self.load_initial_demo()
    }

    pub fn append_stress_history(&mut self) -> Vec<ListOp> {
        self.stress_batch += 1;
        let batch = stress_mock_notifications(&self.session_id, self.stress_batch);
        let mut ops = Vec::new();
        for notif in batch {
            ops.extend(self.apply_acp_notification(notif));
        }
        self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
        ops
    }

    pub fn append_stress_tools(&mut self, tool_count: usize) -> Vec<ListOp> {
        self.stress_batch += 1;
        let batch = stress_tools_notifications(&self.session_id, self.stress_batch, tool_count);
        let mut ops = Vec::new();
        for notif in batch {
            ops.extend(self.apply_acp_notification(notif));
        }
        self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
        ops
    }

    pub fn bump_mock_context_usage(&mut self) {
        let total = self.context_usage.map_or(204_800, |u| u.total.max(1));
        let prev_pct = self.context_usage.map_or(68, |u| u.percentage());
        let next_pct = prev_pct.saturating_add(4).min(95);
        self.context_usage = Some(ContextUsage {
            used: total * u64::from(next_pct) / 100,
            total,
        });
    }
}

fn text_chunk(msg_id: &str, text: &str) -> ContentChunk {
    ContentChunk::new(ContentBlock::Text(TextContent::new(text))).message_id(msg_id)
}

pub fn user_notification(session_id: &SessionId, msg_id: &str, text: &str) -> SessionNotification {
    SessionNotification::new(
        session_id.clone(),
        SessionUpdate::UserMessageChunk(text_chunk(msg_id, text)),
    )
}

fn completed_shell_tool(
    session_id: &SessionId,
    id: &str,
    cmd: &str,
    output: &str,
) -> SessionNotification {
    SessionNotification::new(
        session_id.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new(id.to_string(), cmd)
                .name("shell")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::from(output)]),
        ),
    )
}

pub fn initial_mock_notifications(session_id: &SessionId) -> Vec<SessionNotification> {
    let sid = session_id.clone();
    let mut list = vec![
        user_notification(
            &sid,
            "u-1",
            "Break down how timeline virtualization currently works and what its limitations are.",
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(
                    "tc-1",
                    "rg -n \"updateVisibleContent|installVirtualizedDetailView\" src/",
                )
                .name("ripgrep")
                .kind(ToolKind::Search)
                .status(ToolCallStatus::InProgress),
            ),
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                "tc-1",
                ToolCallUpdateFields::new()
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::from(
                        "src/chat_list.rs:42: fn update_visible_content()\nsrc/detail_view.rs:118: fn install_virtualized_detail_view()",
                    )]),
            )),
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(text_chunk(
                "a-1",
                r"### Limitations of the current approach

- **Memory is not reclaimed while scrolling**: there is no reuse pool (`prepareForReuse()` is unused in chat). Every `AgentMessageCell`, `orderedAssistantViews`, and created [`MultiBufferEditorView`](file:///src/detail_view.rs#L118) stays resident in RAM.
- **Large markdown blocks are not split by line**: if an assistant emits a long wall of text in a single block without breaks, the entire container renders at once.
- **Full pass on resize/update**: [`layoutContent(for:)`](file:///src/chat_list.rs#L42) scans `0..<orderedCells.count` on recomputation (only cached heights per width keep it fast).
- **Minor extra churn**: `rebuildMarkdownViews` initially mounts blocks before the visibility pass detaches off-screen views.",
            )),
        ),
        user_notification(&sid, "u-2", "virtualization details?"),
        completed_shell_tool(
            &sid,
            "sh-1",
            "sed -n '900,1290p' Sources/AgentUI/Agent/AgentChatScrollView.swift",
            "900: func updateVisibleCells(in rect: CGRect, force: Bool = false) { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-2",
            "sed -n '280,450p' Sources/AgentUI/Agent/AgentToolCardView.swift",
            "280: final class AgentToolCardView: NSView { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-3",
            "rg -n \"prepareForReuse\" perf-agent-scroll/Sources/",
            "No matches in AgentChatScrollView.swift",
        ),
        completed_shell_tool(
            &sid,
            "sh-4",
            "sed -n '710,920p' Sources/AgentUI/Agent/AgentToolCardView.swift",
            "710: func installVirtualizedDetailView() { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-5",
            "rg -n \"updateVisible|orderedAssistantViews\" Sources/AgentUI/Agent/AgentToolCardView.swift",
            "112: private var orderedAssistantViews: [NSView] = []",
        ),
        completed_shell_tool(
            &sid,
            "sh-6",
            "rg -n \"updateVisible|orderedAssistantViews\" perf-agent-scroll/Sources/AgentUI/",
            "214: func updateVisibleAssistantViews(in visibleRect: CGRect)",
        ),
        completed_shell_tool(
            &sid,
            "sh-7",
            "sed -n '1275,1425p' Sources/AgentUI/Agent/AgentContentBlocks.swift",
            "1275: struct AgentMarkdownBlock { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-8",
            "sed -n '1275,1425p' Sources/AgentUI/Agent/AgentMessageCellLayout.swift",
            "1275: final class AgentMessageCellLayout { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-9",
            "sed -n '1210,1275p' Sources/AgentUI/Agent/AgentToolCardView.swift",
            "1210: func applyAssistantViewLayout(frames: [CGRect]) { ... }",
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(text_chunk(
                "a-2",
                r"In `perf/agent-scroll`, virtualization is **not classic cell recycling** (like `NSTableView` with a reuse pool and `prepareForReuse()`), but **3-level viewport culling** (`addSubview / removeFromSuperview` + lazy layout).

### How it actually works

1. **Level 1 — messages in [`AgentChatDocumentView`](file:///Sources/AgentUI/Agent/AgentChatScrollView.swift#L900)**: [`AgentChatDocumentView`](file:///Sources/AgentUI/Agent/AgentChatScrollView.swift#L900) keeps all [`AgentMessageCell`](file:///Sources/AgentUI/Agent/AgentMessageCellLayout.swift#L1275) instances in memory (`cells / orderedCells`). [`updateVisibleCells(in:force:)`](file:///Sources/AgentUI/Agent/AgentChatScrollView.swift#L900) binary-searches by `frame` (with a `350pt` buffer and `96pt` hysteresis) to mount visible cells and detach off-screen ones.
2. **Level 2 — blocks inside long assistant messages**: instead of rendering the whole message, only visible block heights are measured and only in-viewport blocks are mounted.

```rust
// Pure GPUI: no QML, rendered directly on Metal
list(self.list_state.clone(), move |ix, window, cx| {
    render_chat_block(ix, window, cx)
})
```",
            )),
        ),
        user_notification(
            &sid,
            "u-3",
            "And how should ACP (`agent-client-protocol`) handle tool groups, streaming, and diffs?",
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(
                    "tc-10",
                    "Read ~/.cargo/.../agent-client-protocol-schema/src/v1/client.rs",
                )
                .name("read_file")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::from(
                    "pub enum SessionUpdate {\n    UserMessageChunk(ContentChunk),\n    AgentMessageChunk(ContentChunk),\n    AgentThoughtChunk(ContentChunk),\n    ToolCall(ToolCall),\n    ToolCallUpdate(ToolCallUpdate),\n    Plan(Plan),\n}",
                )]),
            ),
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(
                    "tc-11",
                    "Edit src/model.rs — group consecutive ToolCalls into worked (...)",
                )
                .name("edit_file")
                .kind(ToolKind::Edit)
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::Diff(
                    Diff::new(
                        "src/model.rs",
                        "self.splice_insert(group_header_idx, tool_group_header);\nself.push_block(tool_item);",
                    )
                    .old_text("self.push_block(tool_item);"),
                )]),
            ),
        ),
        completed_shell_tool(
            &sid,
            "tc-12",
            "cargo test --package aera-agent-chat",
            "test result: ok. 3 passed; 0 failed",
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(text_chunk(
                "a-3",
                r"Consecutive tool calls in a single turn are automatically grouped into a collapsible header like `worked (9 shell)` or `worked (1 read, 1 edit, 1 shell)`:

- When **collapsing a group**, child `tool_call` rows are removed from `ListState` via `splice()`, leaving only the compact header `› worked (9 shell)`.
- When **expanding a group**, each `tool_call` row is re-inserted via `splice()`, preserving full virtualization in `gpui::list`.
- Clicking any individual tool row expands its output or diff.",
            )),
        ),
    ];

    for batch in 1..=3 {
        list.extend(stress_mock_notifications(&sid, batch));
    }

    list
}

pub fn stress_mock_notifications(
    session_id: &SessionId,
    batch_idx: usize,
) -> Vec<SessionNotification> {
    let sid = session_id.clone();
    let mut out = Vec::new();
    for step in 0..3 {
        let n = batch_idx * 3 + step + 1;
        let u_id = format!("stress-u-{n}");
        let a_id = format!("stress-a-{n}");

        out.push(user_notification(
            &sid,
            &u_id,
            &format!("Step #{n}: check scrolling, sticky avatars, and tool grouping in GPUI."),
        ));
        out.push(completed_shell_tool(
            &sid,
            &format!("stress-sh-{n}-1"),
            &format!("rg -n \"group_id\" src/model.rs --glob \"*.rs\" # step {n}"),
            &format!("src/model.rs:24: pub group_id: i32 (step {n})"),
        ));
        out.push(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(
                    format!("stress-ed-{n}-2"),
                    format!("Edit src/turn_{n}.rs — Metal layout"),
                )
                .name("edit_file")
                .kind(ToolKind::Edit)
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::Diff(
                    Diff::new(
                        format!("src/turn_{n}.rs"),
                        format!(
                            "pub fn turn_{n}_cached_height(width: f32) -> f32 {{\n    (width * 0.42).max(28.0)\n}}"
                        ),
                    )
                    .old_text(format!("pub fn turn_{n}_cached_height() -> f32 {{ 42.0 }}")),
                )]),
            ),
        ));
        out.push(completed_shell_tool(
            &sid,
            &format!("stress-sh-{n}-3"),
            &format!("cargo test --quiet stream_turn_{n}"),
            "ok",
        ));
        out.push(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(text_chunk(
                &a_id,
                &format!(
                    r"### Step #{n} verification

- A sequence of 3 tool calls is grouped into `worked (2 shell, 1 edit)` — you can collapse the whole group or click any tool individually.
- The sticky avatar stays pinned at the top edge on the GPUI Metal scene until the next turn boundary."
                ),
            )),
        ));
    }
    out
}

/// Generates a single user + agent turn containing `tool_count` consecutive tool calls
/// (e.g. 1000 tool calls) plus a summary message for scrolling/layout stress testing.
pub fn stress_tools_notifications(
    session_id: &SessionId,
    batch_seq: usize,
    tool_count: usize,
) -> Vec<SessionNotification> {
    let sid = session_id.clone();
    let mut out = Vec::with_capacity(tool_count + 2);
    out.push(user_notification(
        &sid,
        &format!("stress1k-u-{batch_seq}"),
        &format!("Stress test #{batch_seq}: {tool_count} consecutive tool calls and scroll."),
    ));

    for i in 0..tool_count {
        let notif = match i % 4 {
            0 => completed_shell_tool(
                &sid,
                &format!("s1k-{batch_seq}-{i}"),
                &format!("rg -n \"block_{i}\" src/ # tool {}/{tool_count}", i + 1),
                &format!("src/model.rs:{}: match kind {{ ... }}", (i % 400) + 10),
            ),
            1 => SessionNotification::new(
                sid.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(
                        format!("s1k-{batch_seq}-{i}"),
                        format!("Read src/chunk_{}.rs", i % 64),
                    )
                    .name("read_file")
                    .kind(ToolKind::Read)
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::from("pub fn render_row() {}")]),
                ),
            ),
            2 => SessionNotification::new(
                sid.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(
                        format!("s1k-{batch_seq}-{i}"),
                        format!("Edit src/chunk_{}.rs — optimize layout", i % 64),
                    )
                    .name("edit_file")
                    .kind(ToolKind::Edit)
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::Diff(
                        Diff::new(
                            format!("src/chunk_{}.rs", i % 64),
                            "pub fn cached_height() -> f32 { 22.0 }",
                        )
                        .old_text("pub fn cached_height() -> f32 { 24.0 }"),
                    )]),
                ),
            ),
            _ => SessionNotification::new(
                sid.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(
                        format!("s1k-{batch_seq}-{i}"),
                        format!("sed -n '1,40p' src/blocks_ui.rs # step {}", i + 1),
                    )
                    .name("shell")
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::Completed)
                    .content(vec![ToolCallContent::from("ok")]),
                ),
            ),
        };
        out.push(notif);
    }

    out.push(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(text_chunk(
            &format!("stress1k-a-{batch_seq}"),
            &format!("Done: added **{tool_count} tool calls** into a single `worked (...)` group."),
        )),
    ));
    out
}

/// Scripted mock ACP `SessionNotification` stream steps with per-step delays.
///
/// Supports demo keywords in `prompt` (case-insensitive):
/// - `compaction` — streams an in-progress → completed ACP compaction divider with summary
///   (`compaction fail` / `compaction error` and `compaction cancel` exercise failure/cancel states)
/// - `notice` — emits live ACP session notices above the composer
pub fn mock_stream_steps(
    session_id: SessionId,
    prompt: &str,
    turn_seq: u32,
) -> Vec<(Duration, SessionNotification)> {
    let lower = prompt.to_ascii_lowercase();
    let wants_compaction = lower.contains("compaction");
    let wants_notice = lower.contains("notice");
    if wants_compaction || wants_notice {
        return mock_keyword_stream_steps(
            session_id,
            &lower,
            turn_seq,
            wants_compaction,
            wants_notice,
        );
    }

    let thought_id = format!("thought-{turn_seq}");
    let t1 = format!("tool-{turn_seq}-1");
    let t2 = format!("tool-{turn_seq}-2");
    let t3 = format!("tool-{turn_seq}-3");
    let msg_id = format!("agent-{turn_seq}");

    let plan_with = |last_status: PlanEntryStatus| {
        SessionUpdate::Plan(Plan::new(vec![
            PlanEntry::new(
                "Receive SessionNotification from agent-client-protocol",
                PlanEntryPriority::High,
                PlanEntryStatus::Completed,
            ),
            PlanEntry::new(
                "Group consecutive ToolCall items into worked (...)",
                PlanEntryPriority::High,
                PlanEntryStatus::Completed,
            ),
            PlanEntry::new(
                "Render chunks via gpui::list and sticky avatars",
                PlanEntryPriority::Medium,
                last_status,
            ),
        ]))
    };

    let mut steps = vec![
        (
            Duration::from_millis(140),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::AgentThoughtChunk(text_chunk(
                    &thought_id,
                    &format!("Analyzing prompt \"{}\" via ACP SessionUpdate...", prompt.trim()),
                )),
            ),
        ),
        (
            Duration::from_millis(200),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(t1.clone(), "rg -n \"SessionNotification|SessionUpdate\" src/")
                        .name("ripgrep")
                        .kind(ToolKind::Search)
                        .status(ToolCallStatus::InProgress),
                ),
            ),
        ),
        (
            Duration::from_millis(260),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    t1,
                    ToolCallUpdateFields::new()
                        .status(ToolCallStatus::Completed)
                        .content(vec![ToolCallContent::from(
                            "src/model.rs:210: match notif.update { ... }",
                        )]),
                )),
            ),
        ),
        (
            Duration::from_millis(160),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(t2.clone(), "sed -n '1,80p' src/model.rs")
                        .name("shell")
                        .kind(ToolKind::Execute)
                        .status(ToolCallStatus::InProgress),
                ),
            ),
        ),
        (
            Duration::from_millis(240),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
                    t2,
                    ToolCallUpdateFields::new()
                        .status(ToolCallStatus::Completed)
                        .content(vec![ToolCallContent::from("pub struct ChatBlockItem { ... }")]),
                )),
            ),
        ),
        (
            Duration::from_millis(150),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(t3, "Edit src/model.rs — apply live ACP update")
                        .name("edit_file")
                        .kind(ToolKind::Edit)
                        .status(ToolCallStatus::Completed)
                        .content(vec![ToolCallContent::Diff(
                            Diff::new(
                                "src/model.rs",
                                "pub fn apply_acp_notification(&mut self, notif: SessionNotification) {\n    // Grouped + virtualized GPUI\n}",
                            )
                            .old_text("pub fn push_plain_text(&mut self, text: &str) {}"),
                        )]),
                ),
            ),
        ),
        (
            Duration::from_millis(160),
            SessionNotification::new(
                session_id.clone(),
                plan_with(PlanEntryStatus::InProgress),
            ),
        ),
    ];

    let chunks = [
        "Processed the request through the mock **`agent-client-protocol` v1** pipeline on pure **GPUI + Metal**.\n\n",
        "### What ran\n\n",
        "- A sequence of 3 tools (`Search` + `Run` + `Edit`) was grouped automatically into `worked (...)`.\n",
        &format!("- Prompt context: `{}`\n\n", prompt.replace('`', "'")),
        "```rust\nSessionNotification::new(session_id, SessionUpdate::AgentMessageChunk(chunk))\n```\n\n",
        "Everything renders in pure Rust on the GPU without external UI toolkits.",
    ];

    for part in chunks {
        steps.push((
            Duration::from_millis(115),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::AgentMessageChunk(text_chunk(&msg_id, part)),
            ),
        ));
    }

    steps.push((
        Duration::from_millis(110),
        SessionNotification::new(session_id, plan_with(PlanEntryStatus::Completed)),
    ));

    steps
}

fn mock_keyword_stream_steps(
    session_id: SessionId,
    lower_prompt: &str,
    turn_seq: u32,
    wants_compaction: bool,
    wants_notice: bool,
) -> Vec<(Duration, SessionNotification)> {
    let mut steps = Vec::new();
    let msg_id = format!("agent-kw-{turn_seq}");

    if wants_notice {
        steps.push((
            Duration::from_millis(120),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::Notice(
                    Notice::new(NoticeSeverity::Warning, "MCP server 'docs' disconnected")
                        .description(
                            "Continuing without external documentation search tools (mock notice).",
                        ),
                ),
            ),
        ));
        steps.push((
            Duration::from_millis(180),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::Notice(
                    Notice::new(NoticeSeverity::Info, "Switched to fallback context window")
                        .description("Responses may compact earlier turns automatically."),
                ),
            ),
        ));
        if lower_prompt.contains("error") || lower_prompt.contains("fail") {
            steps.push((
                Duration::from_millis(180),
                SessionNotification::new(
                    session_id.clone(),
                    SessionUpdate::Notice(
                        Notice::new(NoticeSeverity::Error, "Rate limit threshold reached")
                            .description("Retrying with exponential backoff (mock error notice)."),
                    ),
                ),
            ));
        }
    }

    if wants_compaction {
        let compaction_id = format!("mock-compaction-{turn_seq}");
        let thought_id = format!("thought-compaction-{turn_seq}");

        if lower_prompt.contains("fail") || lower_prompt.contains("error") {
            steps.push((
                Duration::from_millis(220),
                SessionNotification::new(
                    session_id.clone(),
                    SessionUpdate::CompactionUpdate(CompactionUpdate::new(
                        compaction_id.clone(),
                        CompactionStatus::InProgress,
                    )),
                ),
            ));
            steps.push((
                Duration::from_millis(950),
                SessionNotification::new(
                    session_id.clone(),
                    SessionUpdate::CompactionUpdate(
                        CompactionUpdate::new(compaction_id, CompactionStatus::Failed).error(
                            "Upstream provider returned 503 while compacting conversation history (mock)."
                                .to_string(),
                        ),
                    ),
                ),
            ));
            steps.push((
                Duration::from_millis(200),
                SessionNotification::new(
                    session_id,
                    SessionUpdate::AgentMessageChunk(text_chunk(
                        &msg_id,
                        "Mock compaction failed. Expand the `Worked` group above and click **Compact** to inspect the error details.",
                    )),
                ),
            ));
            return steps;
        }

        if lower_prompt.contains("cancel") {
            steps.push((
                Duration::from_millis(220),
                SessionNotification::new(
                    session_id.clone(),
                    SessionUpdate::CompactionUpdate(CompactionUpdate::new(
                        compaction_id.clone(),
                        CompactionStatus::InProgress,
                    )),
                ),
            ));
            steps.push((
                Duration::from_millis(950),
                SessionNotification::new(
                    session_id.clone(),
                    SessionUpdate::CompactionUpdate(CompactionUpdate::new(
                        compaction_id,
                        CompactionStatus::Cancelled,
                    )),
                ),
            ));
            steps.push((
                Duration::from_millis(200),
                SessionNotification::new(
                    session_id,
                    SessionUpdate::AgentMessageChunk(text_chunk(
                        &msg_id,
                        "Mock compaction was canceled before completing.",
                    )),
                ),
            ));
            return steps;
        }

        steps.push((
            Duration::from_millis(80),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::UsageUpdate(UsageUpdate::new(180_224, 204_800)),
            ),
        ));
        steps.push((
            Duration::from_millis(140),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::AgentThoughtChunk(text_chunk(
                    &thought_id,
                    "Context usage reached 88%; starting ACP context compaction...",
                )),
            ),
        ));
        steps.push((
            Duration::from_millis(220),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::CompactionUpdate(CompactionUpdate::new(
                    compaction_id.clone(),
                    CompactionStatus::InProgress,
                )),
            ),
        ));
        for (delay_ms, chunk) in [
            (
                650,
                "Retained conversation context:\n- Workspace: aera (GPUI + ACP v1 chat)\n",
            ),
            (
                550,
                "- Inline file and directory attachments with disambiguated labels\n- ACP Context Compaction divider with expandable summary card\n",
            ),
            (450, "- Live ACP Session Notices strip above the composer"),
        ] {
            steps.push((
                Duration::from_millis(delay_ms),
                SessionNotification::new(
                    session_id.clone(),
                    SessionUpdate::CompactionSummaryChunk(CompactionSummaryChunk::new(
                        compaction_id.clone(),
                        ContentBlock::Text(TextContent::new(chunk)),
                    )),
                ),
            ));
        }
        steps.push((
            Duration::from_millis(380),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::CompactionUpdate(CompactionUpdate::new(
                    compaction_id,
                    CompactionStatus::Completed,
                )),
            ),
        ));
        steps.push((
            Duration::from_millis(80),
            SessionNotification::new(
                session_id.clone(),
                SessionUpdate::UsageUpdate(UsageUpdate::new(45_056, 204_800)),
            ),
        ));
        steps.push((
            Duration::from_millis(180),
            SessionNotification::new(
                session_id,
                SessionUpdate::AgentMessageChunk(text_chunk(
                    &msg_id,
                    "Context compacted in mock mode. Expand `Worked (1 think, 1 compact)` above and click **Compact** to inspect the retained summary. You can also try `compaction fail`, `compaction cancel`, or `notice`.",
                )),
            ),
        ));
        return steps;
    }

    steps.push((
        Duration::from_millis(160),
        SessionNotification::new(
            session_id,
            SessionUpdate::AgentMessageChunk(text_chunk(
                &msg_id,
                "Emitted live mock session notices above the composer. Dismiss them individually with `×`, or try `notice error` / `compaction`.",
            )),
        ),
    ));
    steps
}
