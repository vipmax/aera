use std::time::Duration;

use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, Diff, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus,
    SessionId, SessionNotification, SessionUpdate, TextContent, ToolCall, ToolCallContent,
    ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
};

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
            "Разбери, как у нас сейчас устроена виртуализация ленты и какие в ней ограничения?",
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
                r#"### В чём ограничения текущего подхода

- **Память не освобождается при скролле**: пула переиспользования нет (`prepareForReuse()` в чате не используется). Все `AgentMessageCell`, `orderedAssistantViews` и уже созданные [`MultiBufferEditorView`](file:///src/detail_view.rs#L118) остаются жить в RAM.
- **Один огромный markdown-блок не режется по строкам**: если ассистент выдал полотно текста в одном блоке без разбивки, весь контейнер рендерится целиком.
- **Полный проход при ресайзе/апдейте**: [`layoutContent(for:)`](file:///src/chat_list.rs#L42) при пересчёте пробегает `0..<orderedCells.count` (спасает только кэширование высоты по ширине).
- **Мелкий лишний churn**: `rebuildMarkdownViews` сначала всё равно монтирует блоки, а затем visibility-pass тут же снимает ушедшие за экран."#,
            )),
        ),
        user_notification(&sid, "u-2", "виртуализация???"),
        completed_shell_tool(
            &sid,
            "sh-1",
            "sed -n '900,1290p' /Users/max/.anydiff/Sources/AnyDiffUI/Agent/AgentChatScrollView.swift",
            "900: func updateVisibleCells(in rect: CGRect, force: Bool = false) { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-2",
            "sed -n '280,450p' /Users/max/.anydiff/Sources/AnyDiffUI/Agent/AgentToolCardView.swift",
            "280: final class AgentToolCardView: NSView { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-3",
            "rg -n \"prepareForReuse\" /Users/max/dev/anydiff-swift/perf-agent-scroll/Sources/",
            "No matches in AgentChatScrollView.swift",
        ),
        completed_shell_tool(
            &sid,
            "sh-4",
            "sed -n '710,920p' /Users/max/.anydiff/Sources/AnyDiffUI/Agent/AgentToolCardView.swift",
            "710: func installVirtualizedDetailView() { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-5",
            "rg -n \"updateVisible|orderedAssistantViews\" Sources/AnyDiffUI/Agent/AgentToolCardView.swift",
            "112: private var orderedAssistantViews: [NSView] = []",
        ),
        completed_shell_tool(
            &sid,
            "sh-6",
            "rg -n \"updateVisible|orderedAssistantViews\" perf-agent-scroll/Sources/AnyDiffUI/",
            "214: func updateVisibleAssistantViews(in visibleRect: CGRect)",
        ),
        completed_shell_tool(
            &sid,
            "sh-7",
            "sed -n '1275,1425p' /Users/max/.anydiff/Sources/AnyDiffUI/Agent/AgentContentBlocks.swift",
            "1275: struct AgentMarkdownBlock { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-8",
            "sed -n '1275,1425p' /Users/max/.anydiff/Sources/AnyDiffUI/Agent/AgentMessageCellLayout.swift",
            "1275: final class AgentMessageCellLayout { ... }",
        ),
        completed_shell_tool(
            &sid,
            "sh-9",
            "sed -n '1210,1275p' /Users/max/.anydiff/Sources/AnyDiffUI/Agent/AgentToolCardView.swift",
            "1210: func applyAssistantViewLayout(frames: [CGRect]) { ... }",
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(text_chunk(
                "a-2",
                r#"В `perf/agent-scroll` сделана **не классическая cell-recycling виртуализация** (как в `NSTableView` с пулом переиспользования и `prepareForReuse()`), а **3-уровневый viewport culling** (`addSubview / removeFromSuperview` + ленивый layout).

### Как это реально работает

1. **Уровень 1 — сообщения в [`AgentChatDocumentView`](file:///Sources/AnyDiffUI/Agent/AgentChatScrollView.swift#L900)**: [`AgentChatDocumentView`](file:///Sources/AnyDiffUI/Agent/AgentChatScrollView.swift#L900) хранит все [`AgentMessageCell`](file:///Sources/AnyDiffUI/Agent/AgentMessageCellLayout.swift#L1275) в памяти (`cells / orderedCells`). [`updateVisibleCells(in:force:)`](file:///Sources/AnyDiffUI/Agent/AgentChatScrollView.swift#L900) бинарным поиском по `frame` (с буфером `350pt` и гистерезисом `96pt`) монтирует видимые ячейки и снимает ушедшие за экран.
2. **Уровень 2 — блоки внутри длинного сообщения ассистента**: вместо рендера целиком считаются только высоты видимых блоков и монтируются только попавшие в окно просмотра.

```rust
// Чистый GPUI: без QML, с рендером прямо на Metal
list(self.list_state.clone(), move |ix, window, cx| {
    render_chat_block(ix, window, cx)
})
```"#,
            )),
        ),
        user_notification(
            &sid,
            "u-3",
            "А как в ACP (`agent-client-protocol`) правильно прокидывать группы тулов, стриминг и диффы?",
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
                    "Edit src/model.rs — группировка последовательных ToolCall в worked (...)",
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
            "cargo test --package aera-rust-gpui",
            "test result: ok. 3 passed; 0 failed",
        ),
        SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(text_chunk(
                "a-3",
                r#"Последовательные вызовы тулов в одном ходе автоматически собираются в сворачиваемую группу вида `worked (9 shell)` или `worked (1 read, 1 edit, 1 shell)`:

- При **сворачивании группы** дочерние строки `tool_call` удаляются из `ListState` через `splice()`, оставляя только компактный заголовок `› worked (9 shell)`.
- При **разворачивании группы** каждая строка `tool_call` вставляется обратно через `splice()`, сохраняя полноценную виртуализацию на уровне `gpui::list`.
- Каждая отдельная строка тула раскрывается по клику и показывает вывод или diff."#,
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
            &format!("Шаг #{n}: проверь скролл, sticky-аватары и группировку тулколов в GPUI."),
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
                    r#"### Результат проверки шага #{n}

- Серия из 3 тулколов объединена в группу `worked (2 shell, 1 edit)` — её можно свернуть целиком или кликнуть по любому тулу отдельно.
- Sticky-аватар держится у верхней кромки на Metal-сцене GPUI вплоть до границы следующего хода."#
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
        &format!("Стресс-тест #{batch_seq}: {tool_count} тулколов подряд и скролл."),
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
                        &format!("Read src/chunk_{}.rs", i % 64),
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
                        &format!("Edit src/chunk_{}.rs — optimize layout", i % 64),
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
                        &format!("sed -n '1,40p' src/blocks_ui.rs # step {}", i + 1),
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
            &format!("Готово: добавлено **{tool_count} тулколов** в одну группу `worked (...)`."),
        )),
    ));
    out
}

/// Scripted mock ACP `SessionNotification` stream steps with per-step delays.
pub fn mock_stream_steps(
    session_id: SessionId,
    prompt: String,
    turn_seq: u32,
) -> Vec<(Duration, SessionNotification)> {
    let thought_id = format!("thought-{turn_seq}");
    let t1 = format!("tool-{turn_seq}-1");
    let t2 = format!("tool-{turn_seq}-2");
    let t3 = format!("tool-{turn_seq}-3");
    let msg_id = format!("agent-{turn_seq}");

    let plan_with = |last_status: PlanEntryStatus| {
        SessionUpdate::Plan(Plan::new(vec![
            PlanEntry::new(
                "Принять SessionNotification из agent-client-protocol",
                PlanEntryPriority::High,
                PlanEntryStatus::Completed,
            ),
            PlanEntry::new(
                "Сгруппировать подряд идущие ToolCall в worked (...)",
                PlanEntryPriority::High,
                PlanEntryStatus::Completed,
            ),
            PlanEntry::new(
                "Отрендерить чанки через gpui::list и sticky-аватары",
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
                    &format!("Анализирую запрос «{}» через ACP SessionUpdate...", prompt.trim()),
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
        "Принял запрос и прогнал его через мок-пайплайн **`agent-client-protocol` v1** на чистом **GPUI + Metal**.\n\n",
        "### Что сейчас отработало\n\n",
        "- Серия из 3 тулов (`Search` + `Run` + `Edit`) автоматически собралась в группу `worked (...)`.\n",
        &format!("- Контекст запроса: `{}`\n\n", prompt.replace('`', "'")),
        "```rust\nSessionNotification::new(session_id, SessionUpdate::AgentMessageChunk(chunk))\n```\n\n",
        "Весь рендер идёт чистым Rust-кодом на GPU без QML и без сторонних UI-китов.",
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
