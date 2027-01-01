use super::*;

#[test]
fn chat_block_item_fits_in_single_cache_line() {
    assert_eq!(std::mem::size_of::<ChatBlockItem>(), 64);
    assert!(std::mem::size_of::<ChatBlockItem>() <= 64);
}

#[test]
fn default_model_has_no_mock_state() {
    let model = ChatSessionModel::default();
    assert_eq!(model.items.len(), 0);
    assert_eq!(model.config_options, Vec::new());
    assert!(model.context_usage.is_none());
    assert_eq!(model.status_text, "");
    assert!(model.session_id.0.is_empty());
    assert!(!model.is_streaming);
}

#[test]
fn groups_nine_shell_calls_and_collapses_cleanly() {
    let mut model = ChatSessionModel::default();
    model.load_initial_demo();
    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup && b.tool_title() == "Worked (9 shells)")
        .expect("worked (9 shells) group should exist");
    assert!(model.items[group_idx].is_first_in_turn);
    assert!(!model.items[group_idx].expanded);

    let before = model.items.len();
    let ops = model.toggle_expanded(group_idx);
    assert_eq!(model.items.len(), before + 9);
    assert!(model.items[group_idx].expanded);
    assert!(matches!(ops.first(), Some(ListOp::Splice { count: 9, .. })));

    let ops = model.toggle_expanded(group_idx);
    assert_eq!(model.items.len(), before);
    assert!(!model.items[group_idx].expanded);
    assert!(matches!(ops.first(), Some(ListOp::Splice { count: 0, .. })));
}

#[test]
fn handles_1000_tool_calls_and_binary_search_turn_bounds() {
    let mut model = ChatSessionModel::default();
    model.load_initial_demo();
    let before = model.items.len();
    model.append_stress_tools(1000);
    // 1 user block + 1 collapsed ToolGroup header + 1 summary block
    assert_eq!(model.items.len(), before + 3);

    let big_group_ix = model
        .items
        .iter()
        .rposition(|b| b.kind() == BlockKind::ToolGroup)
        .expect("expected 1000-tool group");
    let tid = model.items[big_group_ix].turn_id;
    assert_eq!(model.turn_first_index(tid), Some(big_group_ix));
    assert!(model.next_turn_start_index(tid).is_none());

    model.toggle_expanded(big_group_ix);
    assert_eq!(model.items.len(), before + 1003);
    assert_eq!(model.turn_first_index(tid), Some(big_group_ix));

    model.toggle_expanded(big_group_ix);
    assert_eq!(model.items.len(), before + 3);
}

#[test]
fn dynamic_config_options_update_model_and_modes() {
    let mut model = ChatSessionModel::new_demo();
    assert_eq!(model.selected_model_label(), "Gemini 4 Hydrogen");
    assert!(model.set_config_option("model", "claude-sonnet-5.5".to_string()));
    assert_eq!(model.selected_model_label(), "Claude Sonnet 5.5");
    assert!(!model.set_config_option("model", "claude-sonnet-5.5".to_string()));
    assert!(model.set_config_option("reasoning_effort", "medium".to_string()));
    assert_eq!(
        model
            .config_options
            .iter()
            .find(|o| o.id == "reasoning_effort")
            .map(SessionConfigOption::current_label),
        Some("Medium")
    );
}

#[test]
fn streaming_chunks_replace_loading_placeholder_without_duplicating() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, TextContent};

    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("тестовый запрос");

    let make_chunk = |text: &str| {
        SessionNotification::new(
            agent_client_protocol::v1::schema::SessionId::new("s1"),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(text),
            ))),
        )
    };

    model.apply_acp_notification(make_chunk("Привет: проверка «стриминга» — расска"));
    model.apply_acp_notification(make_chunk("жи подробнее:\n"));
    model.apply_acp_notification(make_chunk("- Вариант 1\n- Вариант 2"));
    model.finish_acp_turn("end_turn");

    let agent_texts: Vec<&str> = model
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::Agent)
        .map(ChatBlockItem::raw_text)
        .collect();

    assert_eq!(
        agent_texts,
        vec![
            "Привет: проверка «стриминга» — расскажи подробнее:",
            "• Вариант 1",
            "• Вариант 2",
        ]
    );
}

#[test]
fn extract_search_snippet_matches_content_not_json_keys() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, TextContent};

    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("первый вопрос");
    let notif = SessionNotification::new(
        agent_client_protocol::v1::schema::SessionId::new("s1"),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Здесь подробный ответ про синхронизацию мультибуффера и выделение текста.",
        )))),
    );
    model.apply_acp_notification(notif);
    model.finish_acp_turn("end_turn");
    let json = model.serialize_items();

    assert_eq!(extract_search_snippet(&json, "markdown"), None);
    assert_eq!(extract_search_snippet(&json, "items"), None);
    let snip = extract_search_snippet(&json, "мультибуффера").expect("should match cyrillic");
    assert!(snip.contains("мультибуффера"));
}

#[test]
fn tool_group_active_tracks_streaming_and_completion() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus,
        ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    };

    let mut model = ChatSessionModel::default();
    let sid = SessionId::new("s1");
    model.begin_user_and_agent_turn("check tools");

    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("t1", "ls")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::InProgress),
        ),
    ));
    let gid = model
        .items
        .iter()
        .find(|b| b.kind() == BlockKind::ToolGroup)
        .expect("tool group exists")
        .group_id;
    assert!(model.is_tool_group_active(gid));

    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "t1",
            ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
        )),
    ));
    assert!(model.is_tool_group_active(gid));

    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Done.",
        )))),
    ));
    assert!(!model.is_tool_group_active(gid));

    model.finish_acp_turn("end_turn");
    assert!(!model.is_tool_group_active(gid));
}

#[test]
fn tool_group_title_pluralizes_categories_by_count() {
    use agent_client_protocol::v1::schema::{SessionId, ToolCall, ToolCallStatus, ToolKind};

    let mut model = ChatSessionModel::default();
    let sid = SessionId::new("s1");
    model.begin_user_and_agent_turn("check pluralization");

    let push_tool = |model: &mut ChatSessionModel, id: &str, kind: ToolKind| {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(id.to_string(), id.to_string())
                    .kind(kind)
                    .status(ToolCallStatus::Completed),
            ),
        ));
    };

    push_tool(&mut model, "r1", ToolKind::Read);
    push_tool(&mut model, "s1", ToolKind::Execute);
    push_tool(&mut model, "e1", ToolKind::Edit);
    push_tool(&mut model, "q1", ToolKind::Search);
    push_tool(&mut model, "t1", ToolKind::Think);
    push_tool(&mut model, "f1", ToolKind::Fetch);
    push_tool(&mut model, "o1", ToolKind::Other);

    let group_title = model
        .items
        .iter()
        .find(|b| b.kind() == BlockKind::ToolGroup)
        .expect("singular group")
        .tool_title()
        .to_string();
    assert_eq!(
        group_title,
        "Worked (1 read, 1 shell, 1 edit, 1 search, 1 think, 1 fetch, 1 tool)"
    );

    push_tool(&mut model, "r2", ToolKind::Read);
    push_tool(&mut model, "s2", ToolKind::Execute);
    push_tool(&mut model, "e2", ToolKind::Edit);
    push_tool(&mut model, "q2", ToolKind::Search);
    push_tool(&mut model, "t2", ToolKind::Think);
    push_tool(&mut model, "f2", ToolKind::Fetch);
    push_tool(&mut model, "o2", ToolKind::Other);

    let group_title = model
        .items
        .iter()
        .find(|b| b.kind() == BlockKind::ToolGroup)
        .expect("plural group")
        .tool_title()
        .to_string();
    assert_eq!(
        group_title,
        "Worked (2 reads, 2 shells, 2 edits, 2 searches, 2 thinks, 2 fetches, 2 tools)"
    );
}

#[test]
fn thought_chunks_group_inside_worked_and_stream_across_expand_collapse() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus, ToolKind,
    };

    let mut model = ChatSessionModel::default();
    let sid = SessionId::new("s-think");
    model.begin_user_and_agent_turn("check thought grouping");
    let turn_id = model.active_streaming_turn_id().expect("streaming turn");

    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentThoughtChunk(
            ContentChunk::new(ContentBlock::Text(TextContent::new("**Inspecting**")))
                .message_id("th-1"),
        ),
    ));

    // Pure thought turn should not count as having edited/external tool calls yet.
    assert!(!model.turn_has_tool_calls(turn_id));

    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("tool group created for thought");
    let gid = model.items[group_idx].group_id;
    assert_eq!(model.items[group_idx].tool_title(), "Worked (1 think)");
    assert!(model.is_tool_group_active(gid));

    // Expand group while thought is still streaming, then stream more chunks.
    model.toggle_expanded(group_idx);
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentThoughtChunk(
            ContentChunk::new(ContentBlock::Text(TextContent::new(
                "\nChecking src/model.rs next.",
            )))
            .message_id("th-1"),
        ),
    ));

    let think_idx = group_idx + 1;
    assert_eq!(model.items[think_idx].kind(), BlockKind::ToolCall);
    assert_eq!(model.items[think_idx].group_id, gid);
    let think = model.items[think_idx]
        .as_tool_call()
        .expect("think tool call");
    assert_eq!(think.badge, ToolBadge::Think);
    assert_eq!(think.title.as_ref(), "Inspecting");
    assert_eq!(
        think.detail.as_str(),
        "**Inspecting**\nChecking src/model.rs next."
    );
    assert_eq!(think.status, ToolStatus::InProgress);

    // Subsequent ToolCall finishes the active thought and joins the same group.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("search-1", "rg foo src/")
                .kind(ToolKind::Search)
                .status(ToolCallStatus::Completed),
        ),
    ));
    assert_eq!(
        model.items[think_idx]
            .as_tool_call()
            .expect("think tool call")
            .status,
        ToolStatus::Completed
    );
    assert_eq!(
        model.items[group_idx].tool_title(),
        "Worked (1 think, 1 search)"
    );
    assert!(model.turn_has_tool_calls(turn_id));

    // Agent text closes the active group.
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "All good.",
        )))),
    ));
    assert!(!model.is_tool_group_active(gid));
}

fn tiny_png_bytes() -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(4, 2, image::Rgba([255, 199, 153, 255]));
    let mut out = Vec::new();
    img.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .expect("encode tiny png");
    out
}

#[test]
fn serialize_and_restore_preserves_image_blocks() {
    use crate::inline_image::InlineImage;

    let png = tiny_png_bytes();
    let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, png.clone()));
    let mut model = ChatSessionModel::default();
    model.begin_user_parts_and_agent_turn(&[
        PromptPart::Text("Look at screenshot".to_string()),
        PromptPart::Image(InlineImage {
            id: 1,
            bytes: png.clone().into(),
            mime_type: "image/png".into(),
            width: 4,
            height: 2,
            gpui_image: gpui_img,
            zoom: 1.55,
        }),
    ]);
    model.finish_acp_turn("end_turn");

    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);

    let img_block = restored
        .items
        .iter()
        .find(|b| b.kind() == BlockKind::Image)
        .expect("restored image block")
        .as_image()
        .expect("image payload");
    assert!(
        img_block.image.is_some(),
        "gpui image should be decoded on restore"
    );
    assert_eq!(img_block.size, Some((4, 2)));
    assert_eq!(
        img_block.data.as_ref().map(|d| d.mime_type.as_str()),
        Some("image/png")
    );
    assert!(
        img_block.zoom.is_some_and(|z| (z - 1.55).abs() < 0.001),
        "zoom should roundtrip across serialize_items / restore_items, got {:?}",
        img_block.zoom
    );
}

#[test]
fn replay_preserves_user_images_when_omitted_and_avoids_duplicates_when_replayed() {
    use crate::inline_image::InlineImage;
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, ImageContent, SessionId, TextContent,
    };

    let png = tiny_png_bytes();
    let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, png.clone()));
    let sid = SessionId::new("s-img");

    // Build model with two user turns containing images: turn 1 (text+image) and turn 2 (image-only)
    let mut model = ChatSessionModel::default();
    model.begin_user_parts_and_agent_turn(&[
        PromptPart::Text("first prompt".to_string()),
        PromptPart::Image(InlineImage {
            id: 1,
            bytes: png.clone().into(),
            mime_type: "image/png".into(),
            width: 4,
            height: 2,
            gpui_image: gpui_img.clone(),
            zoom: 1.5,
        }),
    ]);
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "first reply",
        )))),
    ));
    model.finish_acp_turn("end_turn");

    model.begin_user_parts_and_agent_turn(&[PromptPart::Image(InlineImage {
        id: 2,
        bytes: png.clone().into(),
        mime_type: "image/png".into(),
        width: 4,
        height: 2,
        gpui_image: gpui_img,
        zoom: 0.75,
    })]);
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "second reply",
        )))),
    ));
    model.finish_acp_turn("end_turn");

    // Case A: ACP replay drops images (only sends text for turn 1, skips turn 2 user chunk completely)
    let snapshot = model.user_images_snapshot();
    let _ = model.clear_for_replay();
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "first prompt",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "first reply",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "second reply",
        )))),
    ));
    model.restore_user_images(&snapshot);

    let img_count = model
        .items
        .iter()
        .filter(|b| b.as_image().is_some_and(|img| img.image.is_some()))
        .count();
    assert_eq!(img_count, 2, "both omitted user images should be restored");
    let zooms_a: Vec<Option<f32>> = model
        .items
        .iter()
        .filter_map(|b| b.as_image().map(|img| img.zoom))
        .collect();
    assert_eq!(zooms_a, vec![Some(1.5), Some(0.75)]);

    // Case B: ACP replay includes ContentBlock::Image for turn 1 -> no duplicates!
    let _ = model.clear_for_replay();
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "first prompt",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Image(ImageContent::new(
            encode_base64(&png),
            "image/png",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "first reply",
        )))),
    ));
    model.restore_user_images(&snapshot);

    let img_count_after_replayed = model
        .items
        .iter()
        .filter(|b| b.as_image().is_some_and(|img| img.image.is_some()))
        .count();
    assert_eq!(img_count_after_replayed, 2);
    let zooms_b: Vec<Option<f32>> = model
        .items
        .iter()
        .filter_map(|b| b.as_image().map(|img| img.zoom))
        .collect();
    assert_eq!(zooms_b, vec![Some(1.5), Some(0.75)]);
}

#[test]
fn edited_files_stays_pinned_at_end_of_turn_and_roundtrips_json_and_replay() {
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary};
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-ef");
    let mut model = ChatSessionModel::default();
    model.begin_user_parts_and_agent_turn(&[PromptPart::Text("edit files".to_string())]);
    let agent_turn_id = model.active_streaming_turn_id().expect("streaming turn");

    let summary = EditedFilesSummary {
        files: vec![EditedFileItem {
            path: "src/lib.rs".to_string(),
            additions: 12,
            deletions: 3,
        }],
        can_revert: true,
        ..Default::default()
    };

    // Upsert while Loading is present: Loading stays last, EditedFiles sits before Loading.
    let _ = model.upsert_edited_files_for_turn(agent_turn_id, summary.clone());
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Updated lib.rs cleanly.",
        )))),
    ));
    model.finish_acp_turn("end_turn");

    let turn_blocks: Vec<&ChatBlockItem> = model
        .items
        .iter()
        .filter(|b| b.turn_id == agent_turn_id)
        .collect();
    assert_eq!(turn_blocks.len(), 2);
    assert_eq!(turn_blocks[0].kind(), BlockKind::Text);
    assert!(!turn_blocks[0].is_last_in_turn);
    assert_eq!(turn_blocks[1].kind(), BlockKind::EditedFiles);
    assert!(turn_blocks[1].is_last_in_turn);
    assert_eq!(turn_blocks[1].as_edited_files(), Some(&summary));

    // JSON serialize / restore roundtrip preserves edited_files summary.
    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);
    let restored_card = restored
        .items
        .iter()
        .find(|b| b.kind() == BlockKind::EditedFiles)
        .expect("restored card");
    assert_eq!(restored_card.as_edited_files(), Some(&summary));

    // ACP replay snapshot / restore preserves card at end of matching assistant turn.
    let snap = model.edited_files_snapshot();
    assert_eq!(snap.len(), 1);
    let _ = model.clear_for_replay();
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "edit files",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Updated lib.rs cleanly.",
        )))),
    ));
    model.restore_edited_files(&snap);
    let replayed_card = model
        .items
        .iter()
        .find(|b| b.kind() == BlockKind::EditedFiles)
        .expect("replayed card");
    assert_eq!(replayed_card.as_edited_files(), Some(&summary));
    assert!(replayed_card.is_last_in_turn);
}

#[test]
fn user_checkpoints_roundtrip_json_and_acp_replay() {
    use crate::turn_diff::TurnCheckpoint;
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-cp");
    let mut model = ChatSessionModel::default();
    model.begin_user_parts_and_agent_turn(&[PromptPart::Text("first prompt".to_string())]);
    let user_turn = model.last_user_turn_id().expect("user turn");
    let cp = TurnCheckpoint {
        snapshot: serde_json::json!({ "base_commit_hash": "abc123", "is_git_repository": true }),
        undo_restore_snapshot: Some(
            serde_json::json!({ "base_commit_hash": "def456", "is_git_repository": true }),
        ),
    };
    let rev_before = model.metadata_revision;
    let ops = model.set_checkpoint_for_turn(user_turn, cp.clone());
    assert!(!ops.is_empty());
    assert!(model.metadata_revision > rev_before);
    assert_eq!(model.checkpoint_for_turn(user_turn), Some(&cp));

    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    restored.restore_items(&json);
    let r_turn = restored.last_user_turn_id().expect("restored user turn");
    assert_eq!(restored.checkpoint_for_turn(r_turn), Some(&cp));

    let snap = restored.user_checkpoints_snapshot();
    assert_eq!(snap.len(), 1);
    let _ = restored.clear_for_replay();
    restored.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "first prompt",
        )))),
    ));
    restored.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "reply",
        )))),
    ));
    restored.restore_user_checkpoints(&snap);
    let replayed_turn = restored.last_user_turn_id().expect("replayed user turn");
    assert_eq!(restored.checkpoint_for_turn(replayed_turn), Some(&cp));
}

#[test]
fn streaming_agent_chunks_transition_cleanly_to_table_block() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-table");
    let mut model = ChatSessionModel::default();
    model.items.clear();

    let chunks = [
        "Summary:\n| Name | Value |\n",
        "| :--- | ---: |\n",
        "| alpha | 1 |\n| beta | 2 |",
    ];
    for c in chunks {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(c),
            ))),
        ));
    }

    assert_eq!(model.items.len(), 2);
    assert_eq!(model.items[0].kind(), BlockKind::Text);
    assert_eq!(model.items[0].raw_text(), "Summary:");
    assert_eq!(model.items[1].kind(), BlockKind::Table);
    assert_eq!(model.items[1].raw_text(), "Name\tValue\nalpha\t1\nbeta\t2");

    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);
    assert_eq!(restored.items.len(), 2);
    assert_eq!(restored.items[1].kind(), BlockKind::Table);
    assert_eq!(restored.items[1].markdown(), model.items[1].markdown());
}

#[test]
fn acp_replay_and_restore_strip_injected_system_instructions() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-sys-strip");
    let mut model = ChatSessionModel::default();

    // 1. Standalone injected block followed by real user message (typical ACP replay)
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "<system-instructions>\nBe cheeky and write Rust\n</system-instructions>",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "ку ты кто",
        )))),
    ));

    // 2. Concatenated block in a single chunk
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "<system-instructions>\nRule 1\n</system-instructions>\nвторой вопрос",
        )))),
    ));

    assert_eq!(model.items.len(), 2);
    assert_eq!(model.items[0].markdown(), "ку ты кто");
    assert_eq!(model.items[1].markdown(), "второй вопрос");

    // Legacy persisted items containing `<system-instructions>` are also cleaned on restore.
    let legacy_json = serde_json::to_string(&vec![
        ChatBlockItem::text(
            1,
            1,
            AuthorRole::User,
            TextKind::Paragraph,
            "<system-instructions> Old prompt </system-instructions>",
            None,
        )
        .with_turn_bounds(true, false),
        ChatBlockItem::text(
            2,
            1,
            AuthorRole::User,
            TextKind::Paragraph,
            "real message",
            None,
        )
        .with_turn_bounds(false, true),
    ])
    .expect("serialize legacy");

    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&legacy_json);
    assert_eq!(restored.items.len(), 1);
    assert_eq!(restored.items[0].markdown(), "real message");
    assert!(restored.items[0].is_first_in_turn);
    assert!(restored.items[0].is_last_in_turn);

    assert_eq!(
        clean_saved_session_title("<system-instructions> hidden </system-instructions>"),
        None
    );
    assert_eq!(
        clean_saved_session_title("<system-instructions> hidden"),
        None
    );
    assert_eq!(
        clean_saved_session_title("<system-instructions> hidden </system-instructions> hello"),
        Some("hello".to_string())
    );
}

#[test]
fn streaming_agent_chunks_transition_cleanly_to_thematic_break() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-hr");
    let mut model = ChatSessionModel::default();
    model.items.clear();

    let chunks = ["Intro\n\n-", "--\n\n", "Next section"];
    for c in chunks {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(c),
            ))),
        ));
    }

    assert_eq!(model.items.len(), 3);
    assert_eq!(model.items[0].kind(), BlockKind::Text);
    assert_eq!(model.items[1].kind(), BlockKind::ThematicBreak);
    assert_eq!(model.items[1].raw_text(), "");
    assert_eq!(model.items[2].kind(), BlockKind::Text);

    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);
    assert_eq!(restored.items.len(), 3);
    assert_eq!(restored.items[1].kind(), BlockKind::ThematicBreak);
}

#[test]
fn user_multiline_quote_reply_preserves_newlines_on_send_and_acp_replay() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let quoted_prompt = "> - Если текущая память тебя пока не душит\n> (Focused on: \"пока не душит\")\n\nвот именно, особо нет разницы че то\nпонимаешь?";
    let plain_multiline = "первая строка\nвторая строка";

    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn(quoted_prompt);
    let _ = model.finish_acp_turn("end_turn");

    let user_items: Vec<&ChatBlockItem> = model
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::User)
        .collect();
    assert_eq!(user_items.len(), 2);
    assert_eq!(user_items[0].kind(), BlockKind::Quote);
    assert_eq!(
        user_items[1].raw_text(),
        "вот именно, особо нет разницы че то\nпонимаешь?"
    );

    let sid = SessionId::new("s-quote-nl");
    let _ = model.clear_for_replay();
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            quoted_prompt,
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "ок",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            plain_multiline,
        )))),
    ));

    let replayed_user: Vec<&ChatBlockItem> = model
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::User)
        .collect();
    assert_eq!(replayed_user.len(), 3);
    assert_eq!(replayed_user[0].kind(), BlockKind::Quote);
    assert_eq!(
        replayed_user[1].raw_text(),
        "вот именно, особо нет разницы че то\nпонимаешь?"
    );
    assert_eq!(replayed_user[2].raw_text(), plain_multiline);
}

#[test]
fn incremental_streaming_skips_remeasure_for_finalized_blocks_and_matches_full_parse() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let full_markdown = concat!(
        "### Overview\n\n",
        "First paragraph stays immutable once later blocks arrive.\n\n",
        "```rust\nfn demo() {\n\n    println!(\"ok\");\n}\n```\n\n",
        "- Item one\n  continued line\n- Item two\n\n",
        "| ColA | ColB |\n| :--- | ---: |\n| x | 1 |\n| y | 2 |\n\n",
        "> Quoted remark\n\n",
        "Final paragraph still streaming"
    );

    let sid = SessionId::new("s-incr");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("stream test");

    // Stream in small 7-byte chunks across UTF-8 char boundaries.
    let mut byte_pos = 0usize;
    let mut remeasured_indices = Vec::new();
    while byte_pos < full_markdown.len() {
        let mut next_pos = (byte_pos + 7).min(full_markdown.len());
        while next_pos < full_markdown.len() && !full_markdown.is_char_boundary(next_pos) {
            next_pos += 1;
        }
        let chunk = &full_markdown[byte_pos..next_pos];
        let ops = model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(chunk),
            ))),
        ));
        // Only record remeasures after the final paragraph started (when >= 6 agent blocks exist).
        let agent_count = model
            .items
            .iter()
            .filter(|b| b.author == AuthorRole::Agent)
            .count();
        if agent_count >= 7 {
            for op in &ops {
                if let ListOp::Remeasure(r) = op {
                    remeasured_indices.extend(r.clone());
                }
            }
        }
        byte_pos = next_pos;
    }

    // Once the final paragraph was reached, finalized block 0 (at index 1) must NOT be remeasured.
    assert!(
        !remeasured_indices.contains(&1),
        "finalized heading at idx 1 should not be remeasured while streaming tail: {remeasured_indices:?}"
    );
    assert!(
        !remeasured_indices.contains(&2),
        "finalized paragraph at idx 2 should not be remeasured while streaming tail: {remeasured_indices:?}"
    );

    model.finish_acp_turn("end_turn");

    let streamed_agent: Vec<_> = model
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::Agent)
        .map(|b| (b.kind(), b.markdown().to_string(), b.raw_text().to_string()))
        .collect();

    let mut oneshot = ChatSessionModel::default();
    oneshot.begin_user_and_agent_turn("stream test");
    let _ = oneshot.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            full_markdown,
        )))),
    ));
    let _ = oneshot.finish_acp_turn("end_turn");

    let oneshot_agent: Vec<_> = oneshot
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::Agent)
        .map(|b| (b.kind(), b.markdown().to_string(), b.raw_text().to_string()))
        .collect();

    assert_eq!(streamed_agent, oneshot_agent);
}

#[test]
fn streaming_thematic_break_rollback_merges_cleanly_without_stale_blocks() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-hr-merge");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("merge test");

    for chunk in ["Intro\n\nfoo\n---", "x"] {
        let _ = model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(chunk),
            ))),
        ));
    }
    let _ = model.finish_acp_turn("end_turn");

    let agent_texts: Vec<&str> = model
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::Agent)
        .map(ChatBlockItem::raw_text)
        .collect();
    assert_eq!(agent_texts, vec!["Intro", "foo ---x"]);
}

#[test]
fn open_code_fence_fast_path_matches_full_markdown_parse() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-code-fast");
    let chunks = [
        "Intro paragraph.\n\n```ru",
        "st\n",
        "fn main() {",
        "\n",
        "\n",
        "    println!(\"hi\");",
        "\n",
        "}\n",
        "```\n\nAfter code.",
    ];

    let mut model = ChatSessionModel::default();
    let mut full_md = String::new();
    for (i, ch) in chunks.iter().enumerate() {
        full_md.push_str(ch);
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(
                ContentChunk::new(ContentBlock::Text(TextContent::new(*ch))).message_id("m-code"),
            ),
        ));
        let expected = crate::markdown::split_markdown_blocks(&full_md);
        assert_eq!(
            model.items.len(),
            expected.len(),
            "block count mismatch after chunk {i} ({ch:?})"
        );
        for (item, exp) in model.items.iter().zip(expected.iter()) {
            assert_eq!(
                item.raw_text(),
                exp.raw_text.as_str(),
                "raw_text mismatch after chunk {i} ({ch:?})"
            );
            if let Some(code) = item.as_code() {
                assert_eq!(code.lang.as_ref(), exp.code_lang.as_str());
            }
        }
    }
}

#[test]
fn open_code_fence_multiline_initial_chunk_enables_fast_path() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-code-multi");
    let chunks = [
        "```rust\nfn main() {\n    let x = 1;\n",
        "    let y = 2;\n",
        "\n",
        "    println!(\"{x} {y}\");\n",
        "}\n```\n\nDone.",
    ];

    let mut model = ChatSessionModel::default();
    let mut full_md = String::new();
    for (i, ch) in chunks.iter().enumerate() {
        full_md.push_str(ch);
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(
                ContentChunk::new(ContentBlock::Text(TextContent::new(*ch)))
                    .message_id("m-code-multi"),
            ),
        ));
        if i == 0 || i == 1 {
            assert!(
                model.active_tail_is_open_code,
                "multiline initial fence chunk should activate fast path at chunk {i}"
            );
        }
        let expected = crate::markdown::split_markdown_blocks(&full_md);
        assert_eq!(model.items.len(), expected.len());
        for (item, exp) in model.items.iter().zip(expected.iter()) {
            assert_eq!(
                item.raw_text(),
                exp.raw_text.as_str(),
                "mismatch at chunk {i}"
            );
        }
    }
    assert!(!model.active_tail_is_open_code);
}

#[test]
fn thought_chunks_lock_title_append_in_place_and_trim_on_finish() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-thought-fast");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("explain");

    for part in [
        "  \n",
        "**Plan",
        "ning**\n",
        "Step 1: read code.\n",
        "Step 2: optimize.   ",
    ] {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentThoughtChunk(
                ContentChunk::new(ContentBlock::Text(TextContent::new(part))).message_id("th-opt"),
            ),
        ));
    }

    // Expand group and check in-progress state before finish.
    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("thought group");
    model.toggle_expanded(group_idx);
    let think_idx = group_idx + 1;
    let rev_before_finish = model.items[think_idx]
        .as_tool_call()
        .expect("think")
        .content_revision;
    assert!(rev_before_finish > 0);
    assert_eq!(
        model.items[think_idx]
            .as_tool_call()
            .expect("think")
            .title
            .as_ref(),
        "Planning"
    );

    model.finish_acp_turn("Ready");
    let think = model.items[think_idx].as_tool_call().expect("think");
    assert_eq!(think.status, ToolStatus::Completed);
    assert_eq!(
        think.detail.as_str(),
        "**Planning**\nStep 1: read code.\nStep 2: optimize."
    );
}

#[test]
fn push_block_before_edited_files_keeps_tool_index_valid() {
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary};
    use agent_client_protocol::v1::schema::{
        SessionId, ToolCall, ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    };

    let sid = SessionId::new("s-ef-idx");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("edit and run");
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("t-1", "Edit a.rs")
                .kind(ToolKind::Edit)
                .status(ToolCallStatus::Completed),
        ),
    ));
    let turn_id = model.items.last().expect("agent item").turn_id;
    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("tool group");
    model.toggle_expanded(group_idx);

    let summary = EditedFilesSummary {
        files: vec![EditedFileItem {
            path: "a.rs".to_string(),
            additions: 2,
            deletions: 1,
        }],
        can_revert: true,
        ..Default::default()
    };
    let _ = model.upsert_edited_files_for_turn(turn_id, summary);
    assert_eq!(
        model.items.last().expect("tail").kind(),
        BlockKind::EditedFiles
    );

    // Push a second tool call into the expanded group while EditedFiles is pinned at tail.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("t-2", "cargo test")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::InProgress),
        ),
    ));
    assert_eq!(
        model.items.last().expect("tail").kind(),
        BlockKind::EditedFiles
    );

    // Updating t-2 must find it via `tool_index_by_id` without a full rebuild.
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "t-2",
            ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
        )),
    ));
    let t2 = model
        .items
        .iter()
        .find_map(|b| b.as_tool_call().filter(|t| t.tool_id.as_ref() == "t-2"))
        .expect("t-2 item");
    assert_eq!(t2.status, ToolStatus::Completed);
}

#[test]
fn whitespace_agent_message_chunks_do_not_split_tool_group_or_thought() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus, ToolKind,
    };

    let sid = SessionId::new("s-ws-group");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("check grouping");

    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentThoughtChunk(
            ContentChunk::new(ContentBlock::Text(TextContent::new("**Inspecting**")))
                .message_id("th-1"),
        ),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("t1", "rg foo src/")
                .kind(ToolKind::Search)
                .status(ToolCallStatus::Completed),
        ),
    ));

    // Whitespace-only or empty AgentMessageChunks must NOT break the active ToolGroup.
    for (ws, msg_id) in [
        ("\n", None),
        ("   \t\n", Some("m-ws")),
        ("", Some("m-empty")),
    ] {
        let mut chunk = ContentChunk::new(ContentBlock::Text(TextContent::new(ws)));
        if let Some(id) = msg_id {
            chunk = chunk.message_id(id);
        }
        let ops = model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(chunk),
        ));
        assert!(
            ops.is_empty(),
            "whitespace chunk {ws:?} should emit no list ops"
        );
    }

    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("single tool group");
    let gid = model.items[group_idx].group_id;
    assert!(model.is_tool_group_active(gid));

    // Next ToolCall joins the exact same group.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("t2", "read src/lib.rs")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed),
        ),
    ));
    let group_count = model
        .items
        .iter()
        .filter(|b| b.kind() == BlockKind::ToolGroup)
        .count();
    assert_eq!(group_count, 1);
    assert_eq!(
        model.items[group_idx].tool_title(),
        "Worked (1 think, 1 search, 1 read)"
    );
    assert!(model.is_tool_group_active(gid));

    // Thought still active if preceded by whitespace-only AgentMessageChunk before any ToolCall.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentThoughtChunk(
            ContentChunk::new(ContentBlock::Text(TextContent::new("**Next**"))).message_id("th-2"),
        ),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "\n",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentThoughtChunk(
            ContentChunk::new(ContentBlock::Text(TextContent::new("\nStill thinking")))
                .message_id("th-2"),
        ),
    ));
    assert_eq!(
        model.items[group_idx].tool_title(),
        "Worked (2 thinks, 1 search, 1 read)"
    );

    // Non-whitespace AgentMessageChunk closes the active group and renders normally.
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(
            ContentChunk::new(ContentBlock::Text(TextContent::new("Done."))).message_id("m-real"),
        ),
    ));
    assert!(!model.is_tool_group_active(gid));
    assert_eq!(model.items.last().expect("final text").raw_text(), "Done.");
}

#[test]
fn streaming_message_preserves_whitespace_chunks_inside_active_message() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let sid = SessionId::new("s-ws-active");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("paragraphs");

    for part in [
        "First",
        "\n\n",
        "Second",
        "\n\n```rust\nfn f() {",
        "\n",
        "}\n```",
    ] {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(part),
            ))),
        ));
    }
    model.finish_acp_turn("end_turn");

    let agent_items: Vec<(BlockKind, &str)> = model
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::Agent)
        .map(|b| (b.kind(), b.raw_text()))
        .collect();
    assert_eq!(
        agent_items,
        vec![
            (BlockKind::Text, "First"),
            (BlockKind::Text, "Second"),
            (
                BlockKind::Code,
                "fn f() {
}"
            ),
        ]
    );
}

#[test]
fn search_tool_call_extracts_query_and_preserves_across_updates() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, SessionId, TextContent, ToolCall, ToolCallContent, ToolCallStatus,
        ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    };

    let sid = SessionId::new("s-search-query");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("search web");

    // Empty "description" must not mask "query", and "Running search_web" must not win.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sw-1", "Running search_web")
                .kind(ToolKind::Search)
                .status(ToolCallStatus::InProgress)
                .raw_input(serde_json::json!({
                    "description": "",
                    "query": "gpui desktop 2025",
                    "cwd": "/Users/max/dev/aera"
                })),
        ),
    ));

    let gid = model
        .items
        .iter()
        .find(|b| b.kind() == BlockKind::ToolGroup)
        .expect("tool group")
        .group_id;
    let group_ix = model
        .items
        .iter()
        .position(|b| b.group_id == gid)
        .expect("group ix");
    model.toggle_expanded(group_ix);

    let tool = model
        .items
        .iter()
        .find_map(|b| b.as_tool_call().filter(|t| t.tool_id.as_ref() == "sw-1"))
        .expect("sw-1");
    assert_eq!(tool.title.as_ref(), "gpui desktop 2025");

    // Subsequent completion update without raw_input must NOT regress title back to "Running search_web".
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "sw-1",
            ToolCallUpdateFields::new()
                .title("Running search_web")
                .status(ToolCallStatus::Completed)
                .raw_output(serde_json::Value::String(
                    "**Главные новости и обновления**\n\nДлинный текст ответа...".to_string(),
                ))
                .content(vec![ToolCallContent::Content(
                    agent_client_protocol::v1::schema::Content::new(ContentBlock::Text(
                        TextContent::new("Search result body"),
                    )),
                )]),
        )),
    ));

    let tool = model
        .items
        .iter()
        .find_map(|b| b.as_tool_call().filter(|t| t.tool_id.as_ref() == "sw-1"))
        .expect("sw-1 updated");
    assert_eq!(tool.title.as_ref(), "gpui desktop 2025");
    assert_eq!(tool.detail, "Search result body");
}

#[test]
fn search_tool_call_handles_arrays_nested_objects_and_content_preview_fallback() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, SessionId, TextContent, ToolCall, ToolCallContent, ToolCallStatus,
        ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    };

    let sid = SessionId::new("s-search-variants");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("search variants");

    // 1. Array of queries
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sw-arr", "Search")
                .kind(ToolKind::Search)
                .status(ToolCallStatus::Completed)
                .raw_input(serde_json::json!({ "queries": ["gpui 2025", "metal rust"] })),
        ),
    ));

    // 2. Nested action payload (Codex/OpenAI style)
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sw-nested", "")
                .kind(ToolKind::Search)
                .status(ToolCallStatus::Completed)
                .raw_input(serde_json::json!({
                    "action": { "type": "search", "query": "aera workspace" }
                })),
        ),
    ));

    // 3. Local grep search with SearchDirectory + Pattern keeps the pattern
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sw-grep", "Running grep_search")
                .kind(ToolKind::Search)
                .status(ToolCallStatus::Completed)
                .raw_input(serde_json::json!({
                    "SearchDirectory": "/Users/max/dev/aera",
                    "Pattern": "ToolBadge"
                })),
        ),
    ));

    // 4. Empty title + no raw_input falls back to content preview on update
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sw-empty", "")
                .kind(ToolKind::Search)
                .status(ToolCallStatus::InProgress),
        ),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "sw-empty",
            ToolCallUpdateFields::new()
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::Content(
                    agent_client_protocol::v1::schema::Content::new(ContentBlock::Text(
                        TextContent::new("### Desktop GUI apps\nDetails here"),
                    )),
                )]),
        )),
    ));

    let group_ix = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("group ix");
    model.toggle_expanded(group_ix);

    let title_of = |id: &str| {
        model
            .items
            .iter()
            .find_map(|b| b.as_tool_call().filter(|t| t.tool_id.as_ref() == id))
            .expect("tool")
            .title
            .to_string()
    };
    assert_eq!(title_of("sw-arr"), "gpui 2025, metal rust");
    assert_eq!(title_of("sw-nested"), "aera workspace");
    assert_eq!(title_of("sw-grep"), "ToolBadge (aera)");
    assert_eq!(title_of("sw-empty"), "Desktop GUI apps");
}

#[test]
fn restore_user_images_preserves_order_and_monotonic_turn_ids_for_omitted_leading_images() {
    use crate::inline_image::InlineImage;
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let png = tiny_png_bytes();
    let gpui_img = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, png.clone()));
    let sid = SessionId::new("s-img-order");

    let mut model = ChatSessionModel::default();
    model.begin_user_parts_and_agent_turn(&[PromptPart::Image(InlineImage {
        id: 1,
        bytes: png.clone().into(),
        mime_type: "image/png".into(),
        width: 4,
        height: 2,
        gpui_image: gpui_img.clone(),
        zoom: 1.2,
    })]);
    model.finish_acp_turn("end_turn");

    model.begin_user_parts_and_agent_turn(&[PromptPart::Image(InlineImage {
        id: 2,
        bytes: png.clone().into(),
        mime_type: "image/png".into(),
        width: 4,
        height: 2,
        gpui_image: gpui_img,
        zoom: 1.8,
    })]);
    model.finish_acp_turn("end_turn");

    model.begin_user_parts_and_agent_turn(&[PromptPart::Text("final text prompt".to_string())]);
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "final reply",
        )))),
    ));
    model.finish_acp_turn("end_turn");

    let snapshot = model.user_images_snapshot();
    let _ = model.clear_for_replay();
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "final text prompt",
        )))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "final reply",
        )))),
    ));
    model.restore_user_images(&snapshot);

    let zooms: Vec<Option<f32>> = model
        .items
        .iter()
        .filter_map(|b| b.as_image().map(|img| img.zoom))
        .collect();
    assert_eq!(zooms, vec![Some(1.2), Some(1.8)]);
    let turn_ids: Vec<i32> = model.items.iter().map(|b| b.turn_id).collect();
    assert_eq!(turn_ids, vec![1, 2, 3, 4]);
    assert_eq!(model.next_turn_id, 5);
}

#[test]
fn restore_items_normalizes_non_monotonic_turn_ids_and_remaps_checkpoints() {
    use crate::turn_diff::TurnCheckpoint;

    let mut checkpoints = HashMap::new();
    let cp_first = TurnCheckpoint {
        snapshot: serde_json::json!({ "base_commit_hash": "hash-first" }),
        undo_restore_snapshot: None,
    };
    let cp_second = TurnCheckpoint {
        snapshot: serde_json::json!({ "base_commit_hash": "hash-second" }),
        undo_restore_snapshot: None,
    };
    checkpoints.insert(4, cp_first.clone());
    checkpoints.insert(3, cp_second.clone());

    let corrupted_session = PersistedChatSession {
        items: vec![
            ChatBlockItem::text(1, 4, AuthorRole::User, TextKind::Paragraph, "img1", None)
                .with_turn_bounds(true, true),
            ChatBlockItem::text(2, 3, AuthorRole::User, TextKind::Paragraph, "img2", None)
                .with_turn_bounds(true, true),
            ChatBlockItem::text(3, 1, AuthorRole::User, TextKind::Paragraph, "hello", None)
                .with_turn_bounds(true, true),
            ChatBlockItem::text(4, 2, AuthorRole::Agent, TextKind::Paragraph, "world", None)
                .with_turn_bounds(true, true),
        ],
        checkpoints,
        ..Default::default()
    };
    let corrupted_payload =
        serde_json::to_string(&corrupted_session).expect("serialize corrupted payload");

    let mut model = ChatSessionModel::default();
    let _ = model.restore_items(&corrupted_payload);

    let turn_ids: Vec<i32> = model.items.iter().map(|b| b.turn_id).collect();
    assert_eq!(turn_ids, vec![1, 2, 3, 4]);
    assert_eq!(model.next_turn_id, 5);
    assert_eq!(model.checkpoint_for_turn(1), Some(&cp_first));
    assert_eq!(model.checkpoint_for_turn(2), Some(&cp_second));
    assert!(model.checkpoint_for_turn(4).is_none());
}

#[test]
fn normalize_turn_ids_monotonically_updates_collapsed_groups_and_handles_i32_max() {
    use agent_client_protocol::v1::schema::{SessionId, ToolCall, ToolCallStatus, ToolKind};

    let sid = SessionId::new("s-norm-group");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("run tool");
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::ToolCall(
            ToolCall::new("t-norm", "ls")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::Completed),
        ),
    ));
    model.finish_acp_turn("end_turn");

    // Prepend an out-of-order turn (like an omitted user image restored before turn 1)
    // to force `normalize_turn_ids_monotonically` to renumber the Agent turn containing
    // the collapsed ToolGroup.
    model.items.insert(
        0,
        ChatBlockItem::text(
            999,
            10,
            AuthorRole::User,
            TextKind::Paragraph,
            "earlier",
            None,
        )
        .with_turn_bounds(true, true),
    );
    model.normalize_turn_ids_monotonically();
    model.recompute_turn_boundaries();
    model.rebuild_tool_and_group_indices();

    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("collapsed tool group");
    let group_turn_id = model.items[group_idx].turn_id;
    let gid = model.items[group_idx].group_id;
    assert_eq!(group_turn_id, 3);
    assert!(
        model
            .collapsed_groups
            .get(&gid)
            .expect("collapsed children")
            .iter()
            .all(|child| child.turn_id == group_turn_id),
        "collapsed children must have their turn_id renumbered to match header"
    );

    // Expanding the group must keep `model.items` monotonically ordered by `turn_id`.
    let _ = model.toggle_expanded(group_idx);
    assert!(
        model.items.windows(2).all(|w| w[0].turn_id <= w[1].turn_id),
        "turn_ids must remain monotonic after expanding renumbered ToolGroup"
    );

    // Corrupted persisted JSON with `i32::MAX` turn_id must not overflow `next_turn_id`.
    let max_session = PersistedChatSession {
        items: vec![
            ChatBlockItem::text(
                1,
                i32::MAX,
                AuthorRole::User,
                TextKind::Paragraph,
                "max",
                None,
            )
            .with_turn_bounds(true, true),
        ],
        checkpoints: HashMap::new(),
        ..Default::default()
    };
    let json = serde_json::to_string(&max_session).expect("serialize max turn_id");
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);
    assert_eq!(restored.items.len(), 1);
    assert_eq!(restored.items[0].turn_id, i32::MAX);
    assert_eq!(restored.next_turn_id, i32::MAX);
}

#[test]
fn apply_fs_write_and_noop_edited_files_poll_do_not_bump_unrelated_content_revisions() {
    use crate::turn_diff::{EditedFileItem, EditedFilesSummary};
    use agent_client_protocol::v1::schema::{SessionId, ToolCall, ToolCallStatus, ToolKind};

    let sid = SessionId::new("s-rev-probe");
    let mut model = ChatSessionModel::default();
    model.begin_user_and_agent_turn("edit two files");
    let agent_turn_id = model.active_streaming_turn_id().expect("streaming turn");

    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("t-read", "src/main.rs")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed),
        ),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("t-edit-a", "src/alpha.rs")
                .kind(ToolKind::Edit)
                .status(ToolCallStatus::Completed),
        ),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::ToolCall(
            ToolCall::new("t-edit-b", "src/beta.rs")
                .kind(ToolKind::Edit)
                .status(ToolCallStatus::Completed),
        ),
    ));

    // Expand group so tool calls are visible in `self.items` and record their revisions.
    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("tool group");
    let _ = model.toggle_expanded(group_idx);

    let read_idx = model
        .items
        .iter()
        .position(|b| b.tool_id() == "t-read")
        .expect("t-read");
    let edit_a_idx = model
        .items
        .iter()
        .position(|b| b.tool_id() == "t-edit-a")
        .expect("t-edit-a");
    let edit_b_idx = model
        .items
        .iter()
        .position(|b| b.tool_id() == "t-edit-b")
        .expect("t-edit-b");

    let rev_read_before = model.items[read_idx].content_revision;
    let rev_a_before = model.items[edit_a_idx].content_revision;
    let rev_b_before = model.items[edit_b_idx].content_revision;

    // Non-matching fs write must not bump any existing item's content_revision.
    let ops = model.apply_fs_write(
        "/repo/src/unmatched.rs",
        Some("old".to_string()),
        "new".to_string(),
    );
    assert!(ops.is_empty());
    assert_eq!(model.items[read_idx].content_revision, rev_read_before);
    assert_eq!(model.items[edit_a_idx].content_revision, rev_a_before);
    assert_eq!(model.items[edit_b_idx].content_revision, rev_b_before);

    // Matching fs write for `alpha.rs` bumps only `t-edit-a`, not `t-read` or `t-edit-b`.
    let ops = model.apply_fs_write(
        "/repo/src/alpha.rs",
        Some("before".to_string()),
        "after".to_string(),
    );
    assert_eq!(ops.len(), 1);
    assert_eq!(model.items[read_idx].content_revision, rev_read_before);
    assert_eq!(model.items[edit_b_idx].content_revision, rev_b_before);
    assert!(model.items[edit_a_idx].content_revision > rev_a_before);

    // Identical `upsert_edited_files_for_turn` poll must be a complete no-op (no revision bump).
    let summary = EditedFilesSummary {
        files: vec![EditedFileItem {
            path: "src/alpha.rs".to_string(),
            additions: 1,
            deletions: 1,
        }],
        can_revert: true,
        ..Default::default()
    };
    let _ = model.upsert_edited_files_for_turn(agent_turn_id, summary.clone());
    let card_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::EditedFiles)
        .expect("edited files card");
    let card_rev_before = model.items[card_idx].content_revision;
    let meta_rev_before = model.metadata_revision;

    let noop_ops = model.upsert_edited_files_for_turn(agent_turn_id, summary);
    assert!(noop_ops.is_empty());
    assert_eq!(model.items[card_idx].content_revision, card_rev_before);
    assert_eq!(model.metadata_revision, meta_rev_before);
}

#[test]
fn loading_placeholder_cleanup_preserves_turn_boundaries_across_cancel_and_error() {
    use agent_client_protocol::v1::schema::{ContentBlock, ContentChunk, SessionId, TextContent};

    let assert_turn_boundaries = |items: &[ChatBlockItem]| {
        let len = items.len();
        for (i, item) in items.iter().enumerate() {
            let expected_first = i == 0 || items[i - 1].turn_id != item.turn_id;
            let expected_last = i + 1 == len || items[i + 1].turn_id != item.turn_id;
            assert_eq!(
                item.is_first_in_turn, expected_first,
                "is_first_in_turn mismatch at index {i} (turn {})",
                item.turn_id
            );
            assert_eq!(
                item.is_last_in_turn, expected_last,
                "is_last_in_turn mismatch at index {i} (turn {})",
                item.turn_id
            );
        }
    };

    let apply_ops_len = |mut len: usize, ops: &[ListOp]| -> usize {
        for op in ops {
            match op {
                ListOp::Splice { range, count } => {
                    assert!(range.start <= range.end && range.end <= len);
                    len = len - (range.end - range.start) + *count;
                }
                ListOp::Remeasure(range) => {
                    assert!(range.start <= range.end && range.end <= len);
                }
                ListOp::Reset(n) => len = *n,
            }
        }
        len
    };

    // 1. UserMessageChunk arriving after `finish_acp_turn_preserving_loading` must not strand Loading.
    let sid = SessionId::new("s-cancel-loading");
    let mut model = ChatSessionModel::default();
    let (_, init_ops) = model.begin_user_and_agent_turn("first prompt");
    let mut tracked_len = apply_ops_len(0, &init_ops);
    assert_eq!(tracked_len, model.items.len());
    assert!(model.has_loading_placeholder());

    let cancel_ops = model.finish_acp_turn_preserving_loading("Cancelled");
    tracked_len = apply_ops_len(tracked_len, &cancel_ops);
    assert_eq!(tracked_len, model.items.len());
    assert!(model.has_loading_placeholder());

    let user_ops = model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "follow-up prompt",
        )))),
    ));
    tracked_len = apply_ops_len(tracked_len, &user_ops);
    assert_eq!(tracked_len, model.items.len());
    assert!(!model.has_loading_placeholder());
    assert!(
        !model.items.iter().any(ChatBlockItem::is_loading),
        "preserved Loading placeholder must be removed when a new turn begins"
    );
    assert_turn_boundaries(&model.items);

    // 2. `push_system_error` removes Loading cleanly and keeps ListOps + boundaries consistent.
    let (_, turn_ops) = model.begin_user_and_agent_turn("failing prompt");
    tracked_len = apply_ops_len(tracked_len, &turn_ops);
    assert_eq!(tracked_len, model.items.len());
    let err_ops = model.push_system_error("boom");
    tracked_len = apply_ops_len(tracked_len, &err_ops);
    assert_eq!(tracked_len, model.items.len());
    assert!(!model.has_loading_placeholder());
    assert!(!model.items.iter().any(ChatBlockItem::is_loading));
    assert_turn_boundaries(&model.items);

    // 3. `remove_loading_placeholders` handles Loading in the middle or at the start of a turn.
    let mut middle_model = ChatSessionModel {
        items: vec![
            ChatBlockItem::text(1, 1, AuthorRole::User, TextKind::Paragraph, "u", None)
                .with_turn_bounds(true, true),
            ChatBlockItem::text(2, 2, AuthorRole::Agent, TextKind::Paragraph, "a1", None)
                .with_turn_bounds(true, false),
            ChatBlockItem::loading(3, 2).with_turn_bounds(false, false),
            ChatBlockItem::text(4, 2, AuthorRole::Agent, TextKind::Paragraph, "a2", None)
                .with_turn_bounds(false, true),
        ],
        ..Default::default()
    };
    let mut ops = Vec::new();
    let mid_before = middle_model.items.len();
    assert!(middle_model.remove_loading_placeholders(&mut ops));
    assert_eq!(apply_ops_len(mid_before, &ops), middle_model.items.len());
    assert_turn_boundaries(&middle_model.items);
    assert!(!middle_model.items[1].is_last_in_turn);

    let mut start_model = ChatSessionModel {
        items: vec![
            ChatBlockItem::text(1, 1, AuthorRole::User, TextKind::Paragraph, "u", None)
                .with_turn_bounds(true, true),
            ChatBlockItem::loading(2, 2).with_turn_bounds(true, false),
            ChatBlockItem::text(3, 2, AuthorRole::Agent, TextKind::Paragraph, "a2", None)
                .with_turn_bounds(false, true),
        ],
        ..Default::default()
    };
    let mut ops = Vec::new();
    let start_before = start_model.items.len();
    assert!(start_model.remove_loading_placeholders(&mut ops));
    assert_eq!(apply_ops_len(start_before, &ops), start_model.items.len());
    assert_turn_boundaries(&start_model.items);
    assert!(start_model.items[1].is_first_in_turn);
    assert!(start_model.items[1].is_last_in_turn);
}

#[test]
fn non_edit_tools_ignore_diff_output_and_read_content() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, SessionId, TextContent, ToolCall, ToolCallContent, ToolCallLocation,
        ToolCallStatus, ToolCallUpdate, ToolCallUpdateFields, ToolKind,
    };

    let sid = SessionId::new("s-non-edit-diffs");
    let mut model = ChatSessionModel::default();
    let _ = model.begin_user_and_agent_turn("check git diff");

    let git_diff_output = "\
diff --git a/crates/aera-remote/src/server/proxy.rs b/crates/aera-remote/src/server/proxy.rs
--- a/crates/aera-remote/src/server/proxy.rs
+++ b/crates/aera-remote/src/server/proxy.rs
@@ -1,2 +1,3 @@
 fn a() {}
+fn b() {}
diff --git a/src/remote_acp.rs b/src/remote_acp.rs
--- a/src/remote_acp.rs
+++ b/src/remote_acp.rs
@@ -10,2 +10,2 @@
-use crate::old_url;
+use crate::default_release_base_url;
-let url = None;
+let url = Some(default_release_base_url());
";

    // 1. Execute tool (`git diff`) with unified diff in Content and raw_output (both initial and update).
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("exec-git-diff", "git diff")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::InProgress),
        ),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "exec-git-diff",
            ToolCallUpdateFields::new()
                .status(ToolCallStatus::Completed)
                .raw_output(serde_json::json!({ "output": git_diff_output }))
                .content(vec![ToolCallContent::Content(
                    agent_client_protocol::v1::schema::Content::new(ContentBlock::Text(
                        TextContent::new(git_diff_output),
                    )),
                )]),
        )),
    ));

    // 2. Read tool returning JSON `{ path, content }` must never look like a file creation diff.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("read-file", "Read src/remote_acp.rs")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed)
                .locations(vec![ToolCallLocation::new("src/remote_acp.rs")])
                .raw_output(serde_json::json!({
                    "path": "src/remote_acp.rs",
                    "content": "pub fn connect() {}\n"
                })),
        ),
    ));

    // 3. ToolKind::Other running a shell diff command must not scrape raw_output stdout as an edit.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("other-shell-diff", "Run git diff")
                .kind(ToolKind::Other)
                .status(ToolCallStatus::Completed)
                .raw_output(serde_json::json!({ "output": git_diff_output })),
        ),
    ));

    let turn_id = model.active_streaming_turn_id().expect("active turn");
    assert!(
        model.turn_tool_diffs(turn_id).is_empty(),
        "read/execute/non-edit tool outputs must not produce ToolDiff entries, got: {:?}",
        model.turn_tool_diffs(turn_id)
    );

    // 4. Explicit ToolCallContent::Diff on ToolKind::Other (legacy edit tools without kind) still works.
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::ToolCall(
            ToolCall::new("explicit-diff", "Write src/new.rs")
                .kind(ToolKind::Other)
                .status(ToolCallStatus::Completed)
                .content(vec![ToolCallContent::Diff(
                    agent_client_protocol::v1::schema::Diff::new("src/new.rs", "fn x() {}\n"),
                )]),
        ),
    ));
    let diffs = model.turn_tool_diffs(turn_id);
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].path, "src/new.rs");
}

#[test]
fn parse_unified_diff_splits_multifile_patches_by_file() {
    let multi = "\
diff --git a/src/alpha.rs b/src/alpha.rs
--- a/src/alpha.rs
+++ b/src/alpha.rs
@@ -1,2 +1,3 @@
 fn a() {}
+fn a2() {}
diff --git a/src/beta.rs b/src/beta.rs
--- a/src/beta.rs
+++ b/src/beta.rs
@@ -5,2 +5,2 @@
-let old = 1;
+let new = 2;
";
    let parsed =
        super::tool_extract::parse_unified_diff(multi, "fallback.rs").expect("parsed diffs");
    assert_eq!(
        parsed.len(),
        2,
        "must emit one ToolDiff per file: {parsed:?}"
    );
    assert_eq!(parsed[0].path, "src/alpha.rs");
    assert_eq!(parsed[0].added_lines, 1);
    assert_eq!(parsed[0].deleted_lines, 0);
    assert_eq!(parsed[1].path, "src/beta.rs");
    assert_eq!(parsed[1].added_lines, 1);
    assert_eq!(parsed[1].deleted_lines, 1);
}

#[test]
fn turn_has_mutating_tool_calls_excludes_read_search_think_fetch_mode() {
    use agent_client_protocol::v1::schema::{SessionId, ToolCall, ToolCallStatus, ToolKind};

    let sid = SessionId::new("s-mutating-gate");
    let mut model = ChatSessionModel::default();
    let _ = model.begin_user_and_agent_turn("inspect codebase");
    let turn_id = model.active_streaming_turn_id().expect("turn");

    for (id, kind) in [
        ("t-read", ToolKind::Read),
        ("t-search", ToolKind::Search),
        ("t-think", ToolKind::Think),
        ("t-fetch", ToolKind::Fetch),
        ("t-mode", ToolKind::SwitchMode),
    ] {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(id, id)
                    .kind(kind)
                    .status(ToolCallStatus::Completed),
            ),
        ));
        assert!(!model.tool_may_modify_files(id));
    }
    assert!(!model.turn_has_mutating_tool_calls(turn_id));

    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::ToolCall(
            ToolCall::new("t-exec", "cargo test")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::Completed),
        ),
    ));
    assert!(model.tool_may_modify_files("t-exec"));
    assert!(model.turn_has_mutating_tool_calls(turn_id));
}

#[test]
fn collapsed_tool_group_roundtrips_and_continues_on_delta_notifications() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallUpdate,
        ToolCallUpdateFields, ToolKind,
    };

    let sid = SessionId::new("s-delta-group");
    let mut model = ChatSessionModel::default();
    let _ = model.begin_user_and_agent_turn("ку");
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Привет!",
        )))),
    ));
    model.finish_acp_turn("end_turn");

    let _ = model.begin_user_and_agent_turn("что за проект");
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sh-1", "ls -la")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::InProgress),
        ),
    ));

    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);

    let group_idx = restored
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("restored tool group");
    assert_eq!(restored.items[group_idx].tool_title(), "Worked (1 shell)");
    assert_eq!(restored.counts().1, 1);

    // Expanding and re-collapsing restored group must preserve its child tool call.
    let _ = restored.toggle_expanded(group_idx);
    assert_eq!(restored.items[group_idx + 1].tool_id(), "sh-1");
    let _ = restored.toggle_expanded(group_idx);

    // Delta notifications from the resumed turn must merge into the existing turn and ToolGroup.
    restored.is_streaming = true;
    restored.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "sh-1",
            ToolCallUpdateFields::new().status(ToolCallStatus::Completed),
        )),
    ));
    for i in 1..=4 {
        restored.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(format!("rd-{i}"), format!("read file_{i}.rs"))
                    .kind(ToolKind::Read)
                    .status(ToolCallStatus::Completed),
            ),
        ));
    }
    restored.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Это 4MQTT Flow.",
        )))),
    ));
    restored.finish_acp_turn("end_turn");

    let tool_groups: Vec<&ChatBlockItem> = restored
        .items
        .iter()
        .filter(|b| b.kind() == BlockKind::ToolGroup)
        .collect();
    assert_eq!(
        tool_groups.len(),
        1,
        "must merge into one ToolGroup instead of splitting into two"
    );
    assert_eq!(tool_groups[0].tool_title(), "Worked (1 shell, 4 reads)");
    assert!(tool_groups[0].is_first_in_turn);
    assert!(!tool_groups[0].is_last_in_turn);

    let reply_block = restored.items.last().expect("reply block");
    assert_eq!(reply_block.turn_id, tool_groups[0].turn_id);
    assert!(!reply_block.is_first_in_turn);
    assert!(reply_block.is_last_in_turn);

    let _ = restored.toggle_expanded(group_idx);
    let expanded_ids: Vec<&str> = restored
        .items
        .iter()
        .filter(|b| b.kind() == BlockKind::ToolCall)
        .map(ChatBlockItem::tool_id)
        .collect();
    assert_eq!(expanded_ids, vec!["sh-1", "rd-1", "rd-2", "rd-3", "rd-4"]);
    assert_eq!(
        restored.items[group_idx + 1]
            .as_tool_call()
            .expect("sh-1")
            .status,
        ToolStatus::Completed
    );
}

#[test]
fn legacy_snapshot_without_collapsed_groups_resumes_group_counts_on_delta() {
    use agent_client_protocol::v1::schema::{SessionId, ToolCall, ToolCallStatus, ToolKind};

    let legacy_json = serde_json::to_string(&PersistedChatSession {
        items: vec![
            ChatBlockItem::text(1, 1, AuthorRole::User, TextKind::Paragraph, "what?", None)
                .with_turn_bounds(true, true),
            ChatBlockItem::tool_group(2, 2, 1, "Worked (1 shell)").with_turn_bounds(true, true),
        ],
        ..Default::default()
    })
    .expect("serialize legacy");

    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&legacy_json);
    restored.apply_acp_notification(SessionNotification::new(
        SessionId::new("s-legacy"),
        SessionUpdate::ToolCall(
            ToolCall::new("rd-1", "read Cargo.toml")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed),
        ),
    ));

    let groups: Vec<&ChatBlockItem> = restored
        .items
        .iter()
        .filter(|b| b.kind() == BlockKind::ToolGroup)
        .collect();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].tool_title(), "Worked (1 shell, 1 read)");
    assert_eq!(groups[0].turn_id, 2);
}

#[test]
fn restore_items_continues_mid_markdown_and_duplicate_tool_call_updates_in_place() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus, ToolKind,
    };

    let sid = SessionId::new("s-mid-md");
    let mut model = ChatSessionModel::default();
    let _ = model.begin_user_and_agent_turn("explain");
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sh-dup", "ls")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::InProgress),
        ),
    ));
    // Duplicate ToolCall with same tool_call_id must update in-place without duplicating count.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sh-dup", "ls -la")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::Completed),
        ),
    ));
    assert_eq!(model.counts().1, 1);

    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Это **4MQTT",
        )))),
    ));

    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);
    restored.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            " Flow**!",
        )))),
    ));
    restored.finish_acp_turn("end_turn");

    let agent_items: Vec<&ChatBlockItem> = restored
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::Agent)
        .collect();
    assert_eq!(agent_items.len(), 2);
    assert_eq!(agent_items[0].turn_id, agent_items[1].turn_id);
    assert_eq!(agent_items[0].tool_title(), "Worked (1 shell)");
    assert_eq!(agent_items[1].raw_text(), "Это **4MQTT Flow**!");
}

#[test]
fn collapsing_and_expanding_tool_group_mid_stream_preserves_streaming_blocks() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus, ToolKind,
    };

    let mut model = ChatSessionModel::default();
    let sid = SessionId::new("s-toggle-stream");
    let _ = model.begin_user_and_agent_turn("check account");

    for ix in 0..3 {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(format!("sh-{ix}"), format!("cmd {ix}"))
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::Completed),
            ),
        ));
    }

    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("tool group header");
    // Expand the tool group before text streaming begins.
    let _ = model.toggle_expanded(group_idx);
    assert!(model.items[group_idx].expanded);

    // Chunk 1 starts two blocks while the tool group is expanded.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Current session details:\n\n- **Account",
        )))),
    ));

    // User collapses `Worked (...)` mid-stream: items shrink by 3.
    let _ = model.toggle_expanded(group_idx);
    assert!(!model.items[group_idx].expanded);

    // Chunk 2 finishes line 2 and starts line 3.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            ":** `user@example.com` (`consumer`)\n- **Profile:** **Default**",
        )))),
    ));

    // User expands `Worked (...)` mid-stream: items grow by 3.
    let _ = model.toggle_expanded(group_idx);
    assert!(model.items[group_idx].expanded);

    // Chunk 3 finishes line 3 and starts paragraph 4.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            " (`~/.config/agent`)\n\nWhich agent and OS are affected",
        )))),
    ));

    // Collapse again and finish the trailing paragraph.
    let _ = model.toggle_expanded(group_idx);
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            ", and what version is installed?",
        )))),
    ));
    model.finish_acp_turn("end_turn");

    let text_blocks: Vec<&str> = model
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::Agent && b.kind() != BlockKind::ToolGroup)
        .map(ChatBlockItem::markdown)
        .collect();
    assert_eq!(
        text_blocks,
        vec![
            "Current session details:",
            "- **Account:** `user@example.com` (`consumer`)",
            "- **Profile:** **Default** (`~/.config/agent`)",
            "Which agent and OS are affected, and what version is installed?",
        ]
    );

    // Re-expand the tool group and ensure none of its tool calls were overwritten.
    let _ = model.toggle_expanded(group_idx);
    let tool_titles: Vec<&str> = model
        .items
        .iter()
        .filter(|b| b.kind() == BlockKind::ToolCall)
        .map(ChatBlockItem::tool_title)
        .collect();
    assert_eq!(tool_titles, vec!["cmd 0", "cmd 1", "cmd 2"]);
}

#[test]
fn splicing_earlier_items_mid_stream_updates_open_code_and_active_plan_indices() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, Plan, PlanEntry, PlanEntryPriority, PlanEntryStatus, SessionId,
        TextContent, ToolCall, ToolCallStatus, ToolKind,
    };

    let mut model = ChatSessionModel::default();
    let sid = SessionId::new("s-splice-code-plan");

    // Turn 1 (user + agent with a tool call).
    let _ = model.begin_user_and_agent_turn("first turn");
    let first_agent_turn_id = model.current_turn_id;
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("t1", "read file")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed),
        ),
    ));
    model.finish_acp_turn("end_turn");

    // Turn 2 starts streaming an open fenced code block.
    let _ = model.begin_user_and_agent_turn("second turn");
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "```rust\nfn main() {",
        )))),
    ));

    // Insert and then remove an EditedFiles summary on Turn 1 while Turn 2 is streaming.
    let summary = crate::turn_diff::EditedFilesSummary {
        files: vec![crate::turn_diff::EditedFileItem {
            path: "src/lib.rs".to_string(),
            additions: 2,
            deletions: 0,
        }],
        raw_diff: None,
        fallback_diffs: Vec::new(),
        fallback_diffs_blob: None,
        is_reverted: false,
        checkpoint_reverted: false,
        can_revert: false,
        backend_state: None,
    };
    let _ = model.upsert_edited_files_for_turn(first_agent_turn_id, summary);
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "\n    println!(\"ok\");",
        )))),
    ));
    let _ = model.remove_edited_files_for_turn(first_agent_turn_id);
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "\n}\n```",
        )))),
    ));

    let code_blocks: Vec<&str> = model
        .items
        .iter()
        .filter_map(ChatBlockItem::as_code)
        .map(|cb| cb.code.as_str())
        .collect();
    assert_eq!(code_blocks, vec!["fn main() {\n    println!(\"ok\");\n}"]);

    // Now test active Plan updates while toggling Turn 1's tool group above it.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::Plan(Plan::new(vec![PlanEntry::new(
            "Step 1",
            PlanEntryPriority::High,
            PlanEntryStatus::InProgress,
        )])),
    ));
    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("turn 1 tool group");
    let _ = model.toggle_expanded(group_idx);
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::Plan(Plan::new(vec![PlanEntry::new(
            "Step 1",
            PlanEntryPriority::High,
            PlanEntryStatus::Completed,
        )])),
    ));

    let plans: Vec<_> = model
        .items
        .iter()
        .filter_map(ChatBlockItem::as_plan)
        .collect();
    assert_eq!(plans.len(), 1);
    assert!(plans[0].lines[0].done);
}

#[test]
fn collapsing_tool_group_once_mid_stream_does_not_truncate_remaining_lines() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus, ToolKind,
    };

    let mut model = ChatSessionModel::default();
    let sid = SessionId::new("s-collapse-once-stream");
    let _ = model.begin_user_and_agent_turn("check account");

    for ix in 0..5 {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::ToolCall(
                ToolCall::new(format!("sh-{ix}"), format!("cmd {ix}"))
                    .kind(ToolKind::Execute)
                    .status(ToolCallStatus::Completed),
            ),
        ));
    }

    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("tool group header");
    let _ = model.toggle_expanded(group_idx);

    let send = |model: &mut ChatSessionModel, text: &str| {
        model.apply_acp_notification(SessionNotification::new(
            sid.clone(),
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new(text),
            ))),
        ));
    };

    send(&mut model, "Current session details:\n\n- **Account");
    // Collapse once and stay collapsed for all remaining chunks.
    let _ = model.toggle_expanded(group_idx);
    send(
        &mut model,
        ":** `user@example.com` (`consumer`)\n- **Profile:** **Default**",
    );
    send(&mut model, " (`~/.config/agent`)\n- **Quota:**");
    send(
        &mut model,
        " 99% remaining\n\nWhich agent and OS are affected",
    );
    send(&mut model, ", and what version?");
    model.finish_acp_turn("end_turn");

    let text_blocks: Vec<&str> = model
        .items
        .iter()
        .filter(|b| b.author == AuthorRole::Agent && b.kind() != BlockKind::ToolGroup)
        .map(ChatBlockItem::markdown)
        .collect();
    assert_eq!(
        text_blocks,
        vec![
            "Current session details:",
            "- **Account:** `user@example.com` (`consumer`)",
            "- **Profile:** **Default** (`~/.config/agent`)",
            "- **Quota:** 99% remaining",
            "Which agent and OS are affected, and what version?",
        ]
    );
}

#[test]
fn tool_group_records_persists_and_restores_elapsed_seconds() {
    use std::time::{Duration, Instant};

    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus, ToolKind,
    };

    let mut model = ChatSessionModel::default();
    let sid = SessionId::new("s-group-elapsed");
    let _ = model.begin_user_and_agent_turn("inspect repo");

    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sh-1", "git status")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::Completed),
        ),
    ));

    let group_idx = model
        .items
        .iter()
        .position(|b| b.kind() == BlockKind::ToolGroup)
        .expect("tool group header");
    let group_id = model.items[group_idx].group_id;

    // Simulate 14 seconds of active tool group work without sleeping.
    model.active_group_started_at = Instant::now().checked_sub(Duration::from_secs(14));
    assert!(
        model
            .tool_group_display_elapsed_secs(&model.items[group_idx])
            .is_some_and(|secs| secs >= 14)
    );

    // First text chunk finalizes the active tool group and freezes its elapsed duration.
    let ops = model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "Done.",
        )))),
    ));
    assert!(
        ops.iter()
            .any(|op| matches!(op, ListOp::Remeasure(r) if r.contains(&group_idx)))
    );
    let frozen_secs = model.items[group_idx]
        .tool_group_elapsed_secs()
        .expect("elapsed_secs should be persisted on finalized tool group");
    assert!(frozen_secs >= 14);
    assert_eq!(model.items[group_idx].tool_title(), "Worked (1 shell)");

    // Verify JSON serialization/deserialization preserves elapsed_secs.
    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);
    let restored_group = restored
        .items
        .iter()
        .find(|b| b.kind() == BlockKind::ToolGroup)
        .expect("restored tool group");
    assert_eq!(restored_group.tool_group_elapsed_secs(), Some(frozen_secs));

    // Verify reconnect replay snapshot preserves elapsed_secs across fresh replay.
    let snapshot = restored.tool_group_elapsed_snapshot();
    assert_eq!(snapshot, vec![(group_id, frozen_secs)]);

    let mut replayed = ChatSessionModel::default();
    let _ = replayed.begin_user_and_agent_turn("inspect repo");
    replayed.items.push(ChatBlockItem::tool_group(
        99,
        2,
        group_id,
        "Worked (1 shell)",
    ));
    replayed.restore_tool_group_elapsed(&snapshot);
    assert_eq!(
        replayed
            .items
            .last()
            .and_then(ChatBlockItem::tool_group_elapsed_secs),
        Some(frozen_secs)
    );
}

#[test]
fn turn_timestamps_record_persist_normalize_and_replay() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, TextContent, ToolCall, ToolCallStatus, ToolKind,
    };

    let mut model = ChatSessionModel::default();
    let sid = SessionId::new("s-turn-ts");
    let _ = model.begin_user_and_agent_turn("hello world");

    let user_turn_id = model
        .items
        .iter()
        .find(|b| b.author == AuthorRole::User)
        .map(|b| b.turn_id)
        .expect("user turn");
    let agent_turn_id = model
        .items
        .iter()
        .find(|b| b.author == AuthorRole::Agent)
        .map(|b| b.turn_id)
        .expect("agent loading turn");

    // User turn gets a timestamp immediately; loading-only agent turn does not yet.
    assert!(model.turn_timestamp(user_turn_id).is_some());
    assert!(model.turn_timestamp(agent_turn_id).is_none());

    // First real agent content stamps the agent turn.
    let _ = model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("sh-1", "git status")
                .kind(ToolKind::Execute)
                .status(ToolCallStatus::Completed),
        ),
    ));
    let _ = model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "All clean.",
        )))),
    ));
    assert!(model.turn_timestamp(agent_turn_id).is_some());
    assert_eq!(
        model.turn_copy_text(user_turn_id, AuthorRole::User),
        "hello world"
    );
    assert_eq!(
        model.turn_copy_text(agent_turn_id, AuthorRole::Agent),
        "All clean."
    );

    // Override with deterministic timestamps and verify JSON roundtrip.
    model.set_turn_timestamp(user_turn_id, 1_766_100_000);
    model.set_turn_timestamp(agent_turn_id, 1_766_100_045);

    let json = model.serialize_items();
    let mut restored = ChatSessionModel::default();
    let _ = restored.restore_items(&json);
    assert_eq!(restored.turn_timestamp(user_turn_id), Some(1_766_100_000));
    assert_eq!(restored.turn_timestamp(agent_turn_id), Some(1_766_100_045));

    // Verify reconnect replay does not invent timestamps for historical replay,
    // and restore_turn_timestamps restores the saved values accurately.
    let snapshot = restored.turn_timestamps_snapshot();
    assert_eq!(snapshot.len(), 2);

    let mut replayed = ChatSessionModel::default();
    let _ = replayed.clear_for_replay();
    replayed.set_replaying(true);
    let _ = replayed.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "hello world",
        )))),
    ));
    let _ = replayed.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "All clean.",
        )))),
    ));
    replayed.set_replaying(false);
    assert!(replayed.turn_timestamp(1).is_none());
    assert!(replayed.turn_timestamp(2).is_none());

    replayed.restore_turn_timestamps(&snapshot);
    assert_eq!(replayed.turn_timestamp(1), Some(1_766_100_000));
    assert_eq!(replayed.turn_timestamp(2), Some(1_766_100_045));

    // Verify non-monotonic turn normalization remaps timestamps for both User & Agent turns.
    let mut non_mono_ts = HashMap::new();
    non_mono_ts.insert(5, 1_766_000_001);
    non_mono_ts.insert(2, 1_766_000_002);
    let corrupted = PersistedChatSession {
        items: vec![
            ChatBlockItem::text(1, 5, AuthorRole::User, TextKind::Paragraph, "first", None),
            ChatBlockItem::text(2, 2, AuthorRole::Agent, TextKind::Paragraph, "second", None),
        ],
        turn_timestamps: non_mono_ts,
        ..Default::default()
    };
    let corrupted_json = serde_json::to_string(&corrupted).expect("serialize");
    let mut normalized = ChatSessionModel::default();
    let _ = normalized.restore_items(&corrupted_json);
    assert_eq!(normalized.turn_timestamp(1), Some(1_766_000_001));
    assert_eq!(normalized.turn_timestamp(2), Some(1_766_000_002));
}

#[test]
fn format_message_timestamp_parts_formats_same_day_same_year_and_past_year() {
    use chrono::FixedOffset;

    let utc_plus_3 = FixedOffset::east_opt(3 * 3600).expect("valid offset");
    // 2026-12-19 02:54:00 +03:00 -> 2026-12-18 23:54:00 UTC
    let now_ts = chrono::DateTime::parse_from_rfc3339("2026-12-19T02:54:00+03:00")
        .expect("now")
        .timestamp();

    // 20s ago (same local day)
    let (abs, rel) = format_message_timestamp_parts_in_tz(now_ts - 20, now_ts, &utc_plus_3);
    assert_eq!(abs, "02:53");
    assert_eq!(rel, "just now");

    // 5m ago (same local day)
    let (abs, rel) = format_message_timestamp_parts_in_tz(now_ts - 300, now_ts, &utc_plus_3);
    assert_eq!(abs, "02:49");
    assert_eq!(rel, "5m ago");

    // 5h ago (previous local day, same year: 2026-12-18 21:54 +03:00)
    let (abs, rel) = format_message_timestamp_parts_in_tz(now_ts - 5 * 3600, now_ts, &utc_plus_3);
    assert_eq!(abs, "Dec 18, 21:54");
    assert_eq!(rel, "5h ago");

    // 1 year ago (different year: 2025-12-19 02:54 +03:00)
    let prev_year_ts = chrono::DateTime::parse_from_rfc3339("2025-12-19T02:54:00+03:00")
        .expect("prev year")
        .timestamp();
    let (abs, rel) = format_message_timestamp_parts_in_tz(prev_year_ts, now_ts, &utc_plus_3);
    assert_eq!(abs, "Dec 19, 2025, 02:54");
    assert_eq!(rel, "365d ago");
}

#[test]
fn snippet_from_text_handles_ascii_fast_path_utf8_boundaries_and_non_ascii_queries() {
    let text = "Префикс с длинным кириллическим текстом 🚀 перед NeedleWord и хвостом текста после совпадения для проверки обрезки.";
    let ascii_hit = super::snippet_from_text(text, "needleword").expect("ascii snippet");
    assert!(ascii_hit.starts_with('…'));
    assert!(ascii_hit.ends_with('…'));
    assert!(ascii_hit.contains("NeedleWord"));

    let cyrillic_hit = super::snippet_from_text(text, "кириллическим").expect("cyrillic snippet");
    assert!(cyrillic_hit.contains("кириллическим"));

    assert!(super::snippet_from_text(text, "missing").is_none());
    assert!(super::snippet_from_text(text, "").is_none());
}

#[test]
fn restore_tool_diffs_clears_stale_body_blob_when_restoring_loaded_diffs() {
    let mut model = ChatSessionModel::default();
    let tool = ToolCallBlock {
        tool_id: "edit-stale".into(),
        badge: ToolBadge::Edit,
        status: ToolStatus::Completed,
        title: "Edit a.rs".into(),
        file_path: None,
        detail: "updated detail from replay".to_string(),
        diffs: Vec::new(),
        body_blob: None,
        content_revision: 0,
    };
    model
        .items
        .push(ChatBlockItem::tool_call(1, 1, tool).with_turn_bounds(true, true));

    let loaded_diff = ToolDiff::new("a.rs", Some("old\n".to_string()), "new\n");
    model.restore_tool_diffs(&[(vec![loaded_diff], Some("stale-hash".to_string()))]);
    let restored = model.items[0].as_tool_call().expect("tool");
    assert_eq!(restored.diffs.len(), 1);
    assert_eq!(restored.detail, "updated detail from replay");
    assert!(
        restored.body_blob.is_none(),
        "restoring loaded diffs must not attach a potentially stale body_blob hash"
    );

    // By contrast, restoring offloaded diff headers must preserve body_blob and clear detail.
    let mut offloaded_model = ChatSessionModel::default();
    let offloaded_tool = ToolCallBlock {
        tool_id: "edit-offloaded".into(),
        badge: ToolBadge::Edit,
        status: ToolStatus::Completed,
        title: "Edit b.rs".into(),
        file_path: None,
        detail: "replay detail".to_string(),
        diffs: Vec::new(),
        body_blob: None,
        content_revision: 0,
    };
    offloaded_model
        .items
        .push(ChatBlockItem::tool_call(2, 1, offloaded_tool).with_turn_bounds(true, true));
    let mut header_only = ToolDiff::new("b.rs", Some("a\n".to_string()), "b\n");
    header_only.strip_body();
    offloaded_model.restore_tool_diffs(&[(vec![header_only], Some("blob-hash".to_string()))]);
    let restored_off = offloaded_model.items[0].as_tool_call().expect("tool");
    assert_eq!(restored_off.body_blob.as_deref(), Some("blob-hash"));
    assert!(restored_off.is_body_offloaded());
}

#[test]
fn acp_reducer_handles_image_uri_blob_resource_and_image_resource_link() {
    use agent_client_protocol::v1::schema::{
        BlobResourceContents, ContentBlock, ContentChunk, EmbeddedResource,
        EmbeddedResourceResource, ImageContent, ResourceLink, SessionId, SessionNotification,
        SessionUpdate, TextContent,
    };

    let sid = SessionId::new("s-acp-images");
    let mut model = ChatSessionModel::default();

    // 1. ContentBlock::Image with empty data and URI produces a URI-backed ImageBlock directly.
    let img_with_uri = ImageContent::new("", "image/jpeg").uri("file:///tmp/gen.jpg");
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Image(img_with_uri))),
    ));
    assert_eq!(model.items.len(), 1);
    assert_eq!(model.items[0].kind(), BlockKind::Image);
    let uri_blk = model.items[0].as_image().expect("image block");
    assert_eq!(uri_blk.source_uri.as_deref(), Some("file:///tmp/gen.jpg"));
    assert_eq!(uri_blk.display_title(AuthorRole::Agent).as_ref(), "gen.jpg");

    // 2. ContentBlock::Resource with BlobResourceContents image MIME decodes into ImageBlock.
    let png = tiny_png_bytes();
    let blob = BlobResourceContents::new(encode_base64(&png), "file:///tmp/blob.png")
        .mime_type("image/png".to_string());
    let res = EmbeddedResource::new(EmbeddedResourceResource::BlobResourceContents(blob));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Resource(res))),
    ));
    assert_eq!(model.items.len(), 2);
    assert_eq!(model.items[1].kind(), BlockKind::Image);
    assert!(
        model.items[1]
            .as_image()
            .and_then(|b| b.image.as_ref())
            .is_some()
    );

    // 3. ContentBlock::ResourceLink to a raster image produces ImageBlock directly, even with
    // brackets in the name or spaces in URI, and does not merge into a following text chunk.
    let link = ResourceLink::new("portrait [v2].jpg", "file:///tmp/my portrait.jpg")
        .mime_type("image/jpeg".to_string());
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::ResourceLink(link))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "done",
        )))),
    ));
    assert_eq!(model.items.len(), 4);
    assert_eq!(model.items[2].kind(), BlockKind::Image);
    let link_blk = model.items[2].as_image().expect("resource link image");
    assert_eq!(
        link_blk.source_uri.as_deref(),
        Some("file:///tmp/my portrait.jpg")
    );
    assert_eq!(link_blk.alt.as_deref(), Some("portrait [v2].jpg"));
    assert_eq!(model.items[3].kind(), BlockKind::Text);
    assert_eq!(model.items[3].markdown(), "done");
}

#[test]
fn user_message_chunk_files_merge_and_survive_replay_snapshot() {
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, EmbeddedResource, EmbeddedResourceResource, ResourceLink,
        SessionId, SessionNotification, SessionUpdate, TextContent, TextResourceContents,
    };

    let sid = SessionId::new("s-files");
    let mut model = ChatSessionModel::default();

    let res = EmbeddedResource::new(EmbeddedResourceResource::TextResourceContents(
        TextResourceContents::new("fn a() {}", "file:///repo/a.rs"),
    ));
    let link = ResourceLink::new("b.rs", "file:///repo/b.rs");

    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Resource(res))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::ResourceLink(link))),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "please explain",
        )))),
    ));

    assert_eq!(model.items.len(), 2);
    assert_eq!(model.items[0].kind(), BlockKind::Files);
    let files = model.items[0].as_files().expect("merged files block");
    assert_eq!(files.files.len(), 2);
    assert_eq!(files.files[0].name, "a.rs");
    assert_eq!(files.files[1].name, "b.rs");
    assert_eq!(model.items[1].kind(), BlockKind::Text);
    assert_eq!(model.items[1].markdown(), "please explain");

    // Snapshot and replay when agent only echoes text (omitting Resource blocks):
    let saved = model.user_images_snapshot();
    model.clear_for_replay();
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::UserMessageChunk(ContentChunk::new(ContentBlock::Text(TextContent::new(
            "please explain",
        )))),
    ));
    assert_eq!(model.items.len(), 1);
    model.restore_user_images(&saved);
    assert_eq!(model.items.len(), 2);
    assert_eq!(model.items[0].kind(), BlockKind::Files);
    assert_eq!(
        model.items[0]
            .as_files()
            .expect("restored files")
            .files
            .len(),
        2
    );
    assert_eq!(model.items[1].markdown(), "please explain");
}

#[test]
fn compaction_update_and_summary_chunks_patch_in_place_and_toggle() {
    use agent_client_protocol::schema::MaybeUndefined;
    use agent_client_protocol::v1::schema::{
        CompactionStatus, CompactionSummaryChunk, CompactionUpdate, ContentBlock, SessionId,
        SessionNotification, SessionUpdate, TextContent,
    };

    let sid = SessionId::new("s-compact");
    let mut model = ChatSessionModel::default();

    // 1. InProgress compaction groups into a collapsed ToolGroup just like Think.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::CompactionUpdate(CompactionUpdate::new(
            "cmp-1",
            CompactionStatus::InProgress,
        )),
    ));
    assert_eq!(model.items.len(), 1);
    assert_eq!(model.items[0].kind(), BlockKind::ToolGroup);
    assert_eq!(model.items[0].raw_text(), "Worked (1 compact)");

    // 2. Summary chunks stream into the collapsed tool call in place.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::CompactionSummaryChunk(CompactionSummaryChunk::new(
            "cmp-1",
            ContentBlock::Text(TextContent::new("Retained: ")),
        )),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::CompactionSummaryChunk(CompactionSummaryChunk::new(
            "cmp-1",
            ContentBlock::Text(TextContent::new("key decisions")),
        )),
    ));
    assert_eq!(model.items.len(), 1);

    // 3. Completed update with omitted summary preserves streamed summary.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::CompactionUpdate(CompactionUpdate::new(
            "cmp-1",
            CompactionStatus::Completed,
        )),
    ));

    // Expand group to inspect the Compact tool call.
    let ops = model.toggle_expanded(0);
    assert!(!ops.is_empty());
    assert_eq!(model.items.len(), 2);
    let blk = model.items[1].as_tool_call().expect("compact tool call");
    assert_eq!(blk.badge, ToolBadge::Compact);
    assert_eq!(blk.status, ToolStatus::Completed);
    assert_eq!(blk.title.as_ref(), "Context compacted");
    assert_eq!(blk.detail, "Retained: key decisions");

    // 4. toggle_expanded on the Compact row flips expanded flag and emits Remeasure.
    assert!(!model.items[1].expanded);
    let ops = model.toggle_expanded(1);
    assert!(model.items[1].expanded);
    assert!(ops.iter().any(|op| matches!(op, ListOp::Remeasure(_))));

    // 5. Failed update with summary: Null clears summary and stores error.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::CompactionUpdate(
            CompactionUpdate::new("cmp-1", CompactionStatus::Failed)
                .summary(MaybeUndefined::Null)
                .error("Context window exceeded".to_string()),
        ),
    ));
    let blk = model.items[1].as_tool_call().expect("compact tool call");
    assert_eq!(blk.status, ToolStatus::Failed);
    assert_eq!(blk.title.as_ref(), "Compaction failed");
    assert_eq!(blk.detail, "Context window exceeded");

    // 6. First-seen CompactionSummaryChunk adds a second InProgress compaction tool to the group.
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::CompactionSummaryChunk(CompactionSummaryChunk::new(
            "cmp-2",
            ContentBlock::Text(TextContent::new("Second compaction")),
        )),
    ));
    assert_eq!(model.items.len(), 3);
    assert_eq!(model.items[0].raw_text(), "Worked (2 compacts)");
    let second = model.items[2].as_tool_call().expect("second compaction");
    assert_eq!(second.badge, ToolBadge::Compact);
    assert_eq!(second.status, ToolStatus::InProgress);
    assert_eq!(second.detail, "Second compaction");
}

#[test]
fn mock_stream_keywords_emit_compaction_and_notices() {
    let sid = SessionId::new("mock-kw-test");

    let find_compact = |model: &mut ChatSessionModel| {
        if let Some(group_idx) = model
            .items
            .iter()
            .position(|it| it.kind() == BlockKind::ToolGroup)
        {
            model.toggle_expanded(group_idx);
        }
        model
            .items
            .iter()
            .filter_map(ChatBlockItem::as_tool_call)
            .find(|t| t.badge == ToolBadge::Compact)
            .cloned()
            .expect("compact tool call")
    };

    let completed = crate::acp_mock::mock_stream_steps(sid.clone(), "show compaction", 1);
    let mut model = ChatSessionModel::default();
    for (_, notif) in completed {
        model.apply_acp_notification(notif);
    }
    let cmp = find_compact(&mut model);
    assert_eq!(cmp.status, ToolStatus::Completed);
    assert!(cmp.detail.contains("Retained conversation context:"));

    let failed = crate::acp_mock::mock_stream_steps(sid.clone(), "compaction fail", 2);
    let mut fail_model = ChatSessionModel::default();
    for (_, notif) in failed {
        fail_model.apply_acp_notification(notif);
    }
    let fail_cmp = find_compact(&mut fail_model);
    assert_eq!(fail_cmp.status, ToolStatus::Failed);
    assert!(fail_cmp.detail.contains("503"));

    let canceled = crate::acp_mock::mock_stream_steps(sid.clone(), "compaction cancel", 3);
    let mut cancel_model = ChatSessionModel::default();
    for (_, notif) in canceled {
        cancel_model.apply_acp_notification(notif);
    }
    let cancel_cmp = find_compact(&mut cancel_model);
    assert_eq!(cancel_cmp.status, ToolStatus::Cancelled);

    let notices = crate::acp_mock::mock_stream_steps(sid, "notice error", 4);
    let notice_count = notices
        .iter()
        .filter(|(_, n)| matches!(n.update, SessionUpdate::Notice(_)))
        .count();
    assert_eq!(notice_count, 3);
}

#[test]
fn read_image_tool_extracts_preserves_upgrades_and_persists_file_path() {
    use agent_client_protocol::v1::schema::{
        SessionId, ToolCall, ToolCallLocation, ToolCallStatus, ToolCallUpdate,
        ToolCallUpdateFields, ToolKind,
    };

    let sid = SessionId::new("img-read-test");
    let mut model = ChatSessionModel::default();

    // 1. Extraction from `locations`.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("r-loc", "read_file")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed)
                .locations(vec![ToolCallLocation::new("/abs/dir/bust_loc.png")])
                .raw_output(
                    serde_json::json!({ "output": "Showing binary file of type image/png" }),
                ),
        ),
    ));
    // 2. Extraction from `raw_input` using capitalized `"Path"`.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("r-path", "read_file")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed)
                .raw_input(serde_json::json!({ "Path": "/abs/dir/bust_side135.png" })),
        ),
    ));
    // 3. Extraction from nested `arguments.file_path` with `file://` URI.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("r-nested", "read_file")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed)
                .raw_input(serde_json::json!({
                    "arguments": {
                        "file_path": "file:///abs/dir/my%20shot.webp"
                    }
                })),
        ),
    ));
    // 4. Plain filename preserved across update without path fields, then upgraded to abs path.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("r-upgrade", "Read bust_up.png")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::InProgress),
        ),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "r-upgrade",
            ToolCallUpdateFields::new()
                .status(ToolCallStatus::Completed)
                .title("bust_up.png"),
        )),
    ));
    // 5. Failed image read: readable_image_path() is Some, openable_image_path() is None.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("r-fail", "read_file")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Failed)
                .raw_input(serde_json::json!({ "Path": "/abs/dir/missing.png" })),
        ),
    ));
    // 6. Non-image reads (`main.rs`, `icon.svg`) return None.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("r-rs", "read_file")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed)
                .raw_input(serde_json::json!({ "Path": "/abs/dir/main.rs" })),
        ),
    ));
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCall(
            ToolCall::new("r-svg", "read_file")
                .kind(ToolKind::Read)
                .status(ToolCallStatus::Completed)
                .raw_input(serde_json::json!({ "Path": "/abs/dir/icon.svg" })),
        ),
    ));

    // Also verify nested `raw_input` produced the clean basename title and upgrade works.
    let find_tool = |m: &ChatSessionModel, id: &str| -> ToolCallBlock {
        m.items
            .iter()
            .chain(m.collapsed_groups.values().flatten())
            .filter_map(ChatBlockItem::as_tool_call)
            .find(|t| t.tool_id.as_ref() == id)
            .cloned()
            .expect("tool present")
    };

    assert_eq!(
        find_tool(&model, "r-loc").openable_image_path(),
        Some("/abs/dir/bust_loc.png")
    );
    assert_eq!(
        find_tool(&model, "r-path").openable_image_path(),
        Some("/abs/dir/bust_side135.png")
    );
    let nested = find_tool(&model, "r-nested");
    assert_eq!(nested.title.as_ref(), "my shot.webp");
    assert_eq!(nested.openable_image_path(), Some("/abs/dir/my shot.webp"));

    // Preserve basename before upgrade.
    assert_eq!(
        find_tool(&model, "r-upgrade").openable_image_path(),
        Some("bust_up.png")
    );
    // Upgrade basename -> absolute path.
    model.apply_acp_notification(SessionNotification::new(
        sid.clone(),
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "r-upgrade",
            ToolCallUpdateFields::new()
                .raw_input(serde_json::json!({ "Path": "/abs/dir/bust_up.png" })),
        )),
    ));
    assert_eq!(
        find_tool(&model, "r-upgrade").openable_image_path(),
        Some("/abs/dir/bust_up.png")
    );
    // Subsequent update without path must NOT downgrade full path back to basename.
    model.apply_acp_notification(SessionNotification::new(
        sid,
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(
            "r-upgrade",
            ToolCallUpdateFields::new().title("bust_up.png"),
        )),
    ));
    assert_eq!(
        find_tool(&model, "r-upgrade").openable_image_path(),
        Some("/abs/dir/bust_up.png")
    );

    let failed = find_tool(&model, "r-fail");
    assert_eq!(failed.readable_image_path(), Some("/abs/dir/missing.png"));
    assert_eq!(failed.openable_image_path(), None);

    assert_eq!(find_tool(&model, "r-rs").readable_image_path(), None);
    assert_eq!(find_tool(&model, "r-svg").readable_image_path(), None);

    // 7. Legacy persisted session with `file_path: None` falls back to `title`.
    let legacy = ToolCallBlock {
        tool_id: "r-legacy".into(),
        badge: ToolBadge::Read,
        status: ToolStatus::Completed,
        title: "Read `bust_legacy.heic`".into(),
        file_path: None,
        detail: String::new(),
        diffs: Vec::new(),
        body_blob: None,
        content_revision: 0,
    };
    assert_eq!(legacy.openable_image_path(), Some("bust_legacy.heic"));

    // 8. Persistence via `to_persisted_session` keeps `file_path` when `body_blob` is offloaded.
    let prepared = model.prepare_completed_tools_for_persistence(None);
    assert_ne!(prepared.len(), 0);
    let persisted = model.to_persisted_session();
    let json = serde_json::to_string(&persisted).expect("serialize persisted");
    let reloaded = PersistedChatSession::from_json(&json).expect("deserialize persisted");
    let reloaded_loc = reloaded
        .items
        .iter()
        .chain(reloaded.collapsed_groups.values().flatten())
        .filter_map(ChatBlockItem::as_tool_call)
        .find(|t| t.tool_id.as_ref() == "r-loc")
        .expect("reloaded r-loc");
    assert!(reloaded_loc.is_body_offloaded());
    assert_eq!(
        reloaded_loc.openable_image_path(),
        Some("/abs/dir/bust_loc.png")
    );
}

#[test]
fn video_path_helpers_and_tool_call_media_paths() {
    use std::path::Path;

    assert!(crate::is_video_path(Path::new(
        "live_debug_option_right_slowmo.mp4"
    )));
    assert!(crate::is_video_path(Path::new("/tmp/CLIP.MOV")));
    assert!(crate::is_video_path(Path::new("demo.webm")));
    assert!(crate::is_video_path(Path::new("demo.mkv")));
    assert!(!crate::is_video_path(Path::new("shot.png")));
    assert!(!crate::is_video_path(Path::new("main.rs")));

    assert!(crate::is_native_macos_video_path(Path::new("clip.mp4")));
    assert!(crate::is_native_macos_video_path(Path::new("clip.MOV")));
    assert!(crate::is_native_macos_video_path(Path::new("clip.m4v")));
    assert!(!crate::is_native_macos_video_path(Path::new("clip.webm")));
    assert!(!crate::is_native_macos_video_path(Path::new("clip.mkv")));

    let completed_video = ToolCallBlock {
        tool_id: "v-ok".into(),
        badge: ToolBadge::Read,
        status: ToolStatus::Completed,
        title: "live_debug_option_right_slowmo.mp4".into(),
        file_path: Some("/abs/dir/live_debug_option_right_slowmo.mp4".into()),
        detail: "Showing binary file of type video/mp4".to_string(),
        diffs: Vec::new(),
        body_blob: None,
        content_revision: 0,
    };
    assert_eq!(completed_video.readable_image_path(), None);
    assert_eq!(
        completed_video.readable_media_path(),
        Some("/abs/dir/live_debug_option_right_slowmo.mp4")
    );
    assert_eq!(
        completed_video.openable_media_path(),
        Some("/abs/dir/live_debug_option_right_slowmo.mp4")
    );

    let failed_video = ToolCallBlock {
        status: ToolStatus::Failed,
        ..completed_video
    };
    assert_eq!(
        failed_video.readable_media_path(),
        Some("/abs/dir/live_debug_option_right_slowmo.mp4")
    );
    assert_eq!(failed_video.openable_media_path(), None);
}

#[test]
fn compact_persisted_session_tool_blobs_and_apply_hashes_respect_content_revision() {
    let mut model = ChatSessionModel::default();
    model.items.push(
        ChatBlockItem::tool_call(
            1,
            1,
            ToolCallBlock {
                tool_id: "t-stable".into(),
                badge: ToolBadge::Run,
                status: ToolStatus::Completed,
                title: "Run 1".into(),
                file_path: None,
                detail: "stable output".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 3,
            },
        )
        .with_turn_bounds(true, false),
    );
    model.items.push(
        ChatBlockItem::tool_call(
            2,
            1,
            ToolCallBlock {
                tool_id: "t-changed".into(),
                badge: ToolBadge::Run,
                status: ToolStatus::Completed,
                title: "Run 2".into(),
                file_path: None,
                detail: "old output".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 1,
            },
        )
        .with_turn_bounds(false, true),
    );

    let mut persisted = model.to_persisted_session();
    let compacted = super::snapshots::compact_persisted_session_tool_blobs(
        &mut persisted,
        None,
        &HashMap::new(),
    );
    assert_eq!(compacted.tool_blobs.len(), 2);
    assert_eq!(compacted.root_hashes.len(), 2);

    // Mutate item 2 before the background hashes return -> stale hash must be ignored.
    let tool2 = model.items[1].as_tool_call_mut().expect("tool 2");
    tool2.detail = "newer output".to_string();
    tool2.bump_revision();

    model.apply_prepared_tool_hashes(&compacted.root_hashes);
    assert_eq!(
        model.items[0]
            .as_tool_call()
            .expect("tool 1")
            .body_blob
            .as_deref(),
        Some(compacted.root_hashes[0].2.as_str())
    );
    assert!(
        model.items[1]
            .as_tool_call()
            .expect("tool 2")
            .body_blob
            .is_none(),
        "stale background hash must not attach to a modified tool"
    );
}
