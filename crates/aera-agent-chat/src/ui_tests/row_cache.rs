use crate::acp_client::AcpEvent;
use crate::chat_view::{ChatView, bind_chat_keys};
use crate::model::{BlockKind, ImageBlock, ListOp};
use crate::selection::{ChatSelection, TextAnchor};
use crate::text_input;
use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, SessionNotification, SessionUpdate, TextContent, ToolCall,
    ToolCallStatus, ToolKind,
};
use gpui::{TestAppContext, px};

#[gpui::test]
fn test_cached_chat_rows_preserve_selection_bounds_and_invalidate_per_row(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.list_state =
            crate::chat_list::ChatListState::new(1, gpui::ListAlignment::Bottom, px(100.))
                .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = false;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let (user_id, group_id, text_id, code_id, active_group_id) = cx.update(|window, cx| {
        let ids = view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state.update(cx, |input, cx| {
                input.set_value("hello cache", cx);
            });
            v.submit_input(cx);
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::ToolCall(
                        ToolCall::new("tc-1", "read src/lib.rs")
                            .kind(ToolKind::Read)
                            .status(ToolCallStatus::Completed),
                    ),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid.clone(),
                    SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                        TextContent::new(
                            "alpha beta gamma delta\n\n```rust\nfn cached_fn() {}\n```",
                        ),
                    ))),
                )),
                cx,
            );
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );

            // Second turn has an active (pulsing) collapsed tool group at the tail.
            v.input_state.update(cx, |input, cx| {
                input.set_value("second prompt", cx);
            });
            v.submit_input(cx);
            v.handle_acp_event(
                AcpEvent::Notification(SessionNotification::new(
                    sid,
                    SessionUpdate::ToolCall(
                        ToolCall::new("tc-live", "running check")
                            .kind(ToolKind::Execute)
                            .status(ToolCallStatus::InProgress),
                    ),
                )),
                cx,
            );

            let items = &v.model.items;
            let user_id = items[0].id;
            let group_id = items
                .iter()
                .find(|b| b.kind() == BlockKind::ToolGroup)
                .expect("completed tool group")
                .id;
            let text_id = items
                .iter()
                .find(|b| b.kind() == BlockKind::Text)
                .expect("paragraph block")
                .id;
            let code_id = items
                .iter()
                .find(|b| b.kind() == BlockKind::Code)
                .expect("code block")
                .id;
            let active_group_id = items
                .iter()
                .rev()
                .find(|b| b.kind() == BlockKind::ToolGroup)
                .expect("active tool group")
                .id;
            (user_id, group_id, text_id, code_id, active_group_id)
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        ids
    });

    // Verify completed rows are cached while active ToolGroup is left uncached,
    // and rendered_texts + rendered_row_bounds are populated via replay.
    let (
        text_entity_1,
        code_entity_1,
        group_entity_1,
        text_renders_1,
        code_renders_1,
        group_renders_1,
        texts_before,
        bounds_before,
    ) = cx.update(|window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cache = &v.render_cache.row_cache;
        assert!(cache.slot_entity_id(user_id).is_some());
        assert!(cache.slot_entity_id(group_id).is_some());
        let text_ent = cache.slot_entity_id(text_id).expect("cached text row");
        let code_ent = cache.slot_entity_id(code_id).expect("cached code row");
        let group_ent = cache.slot_entity_id(group_id).expect("cached group row");
        let text_renders = cache.slot_render_count(text_id).expect("text render count");
        let code_renders = cache.slot_render_count(code_id).expect("code render count");
        let group_renders = cache
            .slot_render_count(group_id)
            .expect("group render count");
        assert_eq!(text_renders, 1, "expected initial cached text render once");
        assert_eq!(code_renders, 1, "expected initial cached code render once");
        assert_eq!(
            group_renders, 1,
            "expected initial cached group render once"
        );
        assert!(
            cache.slot_entity_id(active_group_id).is_none(),
            "active ToolGroup must remain uncached while pulsing"
        );
        let texts_cnt = v.selection_state.rendered_texts.borrow().len();
        let bounds_cnt = v.selection_state.rendered_row_bounds.borrow().len();
        assert!(texts_cnt >= 3, "expected replayed texts, got {texts_cnt}");
        assert!(
            bounds_cnt >= 5,
            "expected tracked row bounds, got {bounds_cnt}"
        );
        (
            text_ent,
            code_ent,
            group_ent,
            text_renders,
            code_renders,
            group_renders,
            texts_cnt,
            bounds_cnt,
        )
    });

    // Redrawing unchanged rows (like on an aura/pulse frame) must keep identical slot entities,
    // actually hit GPUI reuse_prepaint/reuse_paint (render_count stays unchanged),
    // and still replay the exact same rendered_texts + rendered_row_bounds.
    cx.update(|window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cache = &v.render_cache.row_cache;
        assert_eq!(cache.slot_entity_id(text_id), Some(text_entity_1));
        assert_eq!(cache.slot_entity_id(code_id), Some(code_entity_1));
        assert_eq!(cache.slot_entity_id(group_id), Some(group_entity_1));
        assert_eq!(
            cache.slot_render_count(text_id),
            Some(text_renders_1),
            "cached text row must hit GPUI reuse_prepaint without re-rendering"
        );
        assert_eq!(
            cache.slot_render_count(code_id),
            Some(code_renders_1),
            "cached code row must hit GPUI reuse_prepaint without re-rendering"
        );
        assert_eq!(
            cache.slot_render_count(group_id),
            Some(group_renders_1),
            "cached group row must hit GPUI reuse_prepaint without re-rendering"
        );
        assert_eq!(
            v.selection_state.rendered_texts.borrow().len(),
            texts_before
        );
        assert_eq!(
            v.selection_state.rendered_row_bounds.borrow().len(),
            bounds_before
        );
    });

    // Mutating selection on text_id invalidates ONLY text_id's cached row entity in the same frame.
    let text_entity_2 = cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.selection_state.selection = Some(ChatSelection {
                anchor: TextAnchor {
                    item_id: text_id,
                    offset: 0,
                },
                focus: TextAnchor {
                    item_id: text_id,
                    offset: 5,
                },
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cache = &v.render_cache.row_cache;
        let text_ent_after = cache.slot_entity_id(text_id).expect("text row slot");
        assert_ne!(
            text_ent_after, text_entity_1,
            "selection change must replace text row entity cleanly in same frame"
        );
        assert_eq!(cache.slot_render_count(text_id), Some(1));
        assert_eq!(
            cache.slot_entity_id(code_id),
            Some(code_entity_1),
            "untouched code row must stay cached"
        );
        assert_eq!(
            cache.slot_render_count(code_id),
            Some(code_renders_1),
            "untouched code row must still hit reuse_prepaint while sibling invalidates"
        );
        text_ent_after
    });

    // Expanding completed ToolGroup updates row count and bounds cleanly.
    let group_ix = view.read_with(cx, |v, _| {
        v.model
            .items
            .iter()
            .position(|b| b.id == group_id)
            .expect("group index")
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.toggle_expanded(group_ix, cx));
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.selection_state.rendered_row_bounds.borrow().len() > bounds_before,
            "expanding tool group should expose inner tool call row bounds"
        );
    });

    // Theme change bumps style_epoch, remeasures rows uncached on frame 1, and rebuilds cached slots on frame 2.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let mut theme = v.theme.clone();
            theme.bg = gpui::rgb(0x101820).into();
            v.set_theme(theme, cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let cache = &v.render_cache.row_cache;
        assert_ne!(cache.slot_entity_id(text_id), Some(text_entity_2));
        assert_ne!(cache.slot_entity_id(code_id), Some(code_entity_1));
        assert!(cache.cached_slot_count() >= 4);
    });

    // Reset clears cached slots completely.
    cx.update(|_, cx| {
        view.update(cx, |v, _| {
            v.model.items.clear();
            v.apply_ops(vec![ListOp::Reset(0)]);
            assert_eq!(v.render_cache.row_cache.cached_slot_count(), 0);
        });
    });
}

#[gpui::test]
fn test_avatar_resize_remeasures_cached_row_heights_without_overlap(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.model.begin_user_and_agent_turn("hi");
        let sid = v.model.session_id.clone();
        v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("ok"),
            ))),
        ));
        v.model.finish_acp_turn("end_turn");
        let total = v.model.items.len() + 1;
        v.list_state =
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Top, px(100.))
                .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = true;
        v.set_avatar_size(24.0, cx);
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let r0 = v.row_bounds(0).expect("row 0 bounds at 24px");
        let r1 = v.row_bounds(1).expect("row 1 bounds at 24px");
        assert!(
            (f32::from(r0.size.height) - 54.0).abs() <= 2.0,
            "expected ~54px height at 24px avatar, got {:?}",
            r0.size.height
        );
        assert!(r1.top() >= r0.bottom() - px(0.5));
        assert!(
            v.render_cache
                .row_cache
                .slot_entity_id(v.model.items[0].id)
                .is_some()
        );
    });

    // Resize avatar 24 -> 64 via set_avatar_size: single redraw must reach >= 94px with no overlap.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| v.set_avatar_size(64.0, cx));
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let r0 = v.row_bounds(0).expect("row 0 bounds at 64px");
        let r1 = v.row_bounds(1).expect("row 1 bounds at 64px");
        assert!(
            f32::from(r0.size.height) >= 93.0,
            "expected >=94px height after avatar resize to 64px, got {:?}",
            r0.size.height
        );
        assert!(
            r1.top() >= r0.bottom() - px(0.5),
            "row 1 ({r1:?}) must not overlap row 0 ({r0:?})",
        );
    });

    // Draw once more to populate cache at 64px, then change avatars.size WITHOUT remeasure_items:
    // row_cache itself must detect layout-key mismatch and avoid pinning stale 94px height.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| {
            v.avatars.size = 24.0;
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let r0 = v.row_bounds(0).expect("row 0 bounds back at 24px");
        let r1 = v.row_bounds(1).expect("row 1 bounds back at 24px");
        assert!(
            f32::from(r0.size.height) <= 58.0,
            "row_cache must drop stale height on layout-key change, got {:?}",
            r0.size.height
        );
        assert!(r1.top() >= r0.bottom() - px(0.5));
    });
}

#[gpui::test]
fn test_bottom_aligned_expand_and_scroll_over_image_zoom_pill(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let mut png1 = Vec::new();
    image::RgbaImage::from_pixel(662, 160, image::Rgba([40, 40, 40, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut png1),
            image::ImageFormat::Png,
        )
        .expect("encode png1");
    let gpui_img1 = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, png1));

    let mut png2 = Vec::new();
    image::RgbaImage::from_pixel(1550, 784, image::Rgba([60, 60, 60, 255]))
        .write_to(
            &mut std::io::Cursor::new(&mut png2),
            image::ImageFormat::Png,
        )
        .expect("encode png2");
    let gpui_img2 = std::sync::Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, png2));

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();

        let b0 = crate::model::ChatBlockItem::image(
            100,
            1,
            crate::model::AuthorRole::User,
            ImageBlock {
                image: Some(gpui_img1),
                size: Some((662, 160)),
                ..Default::default()
            },
        )
        .with_turn_bounds(true, true);
        let b1 = crate::model::ChatBlockItem::image(
            101,
            2,
            crate::model::AuthorRole::User,
            ImageBlock {
                image: Some(gpui_img2),
                size: Some((1550, 784)),
                ..Default::default()
            },
        )
        .with_turn_bounds(true, true);
        v.model.items.push(b0);
        v.model.items.push(b1);

        v.model.begin_user_and_agent_turn("check cursor");
        let sid = v.model.session_id.clone();
        for i in 0..52 {
            v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(format!("tc-{i}"), format!("rg -n tool_{i} crates/ src/"))
                        .kind(ToolKind::Execute)
                        .status(ToolCallStatus::Completed),
                ),
            ));
        }
        v.model.apply_acp_notification(SessionNotification::new(
            sid,
            SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                TextContent::new("Done.\n\n- item 1\n- item 2\n- item 3"),
            ))),
        ));
        v.model.finish_acp_turn("end_turn");

        let total = v.model.items.len() + 1;
        v.list_state =
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Bottom, px(100.))
                .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = false;
        v
    });
    let cx = &mut cx;

    // Start pinned at bottom (`ListAlignment::Bottom`), expand tool group, then scroll up so the
    // inline image is visible (like scrolling up to inspect a screenshot above an expanded tool list).
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let group_ix = view
            .read(cx)
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolGroup)
            .expect("group");
        crate::inline_image::clear_recorded_image_bounds();
        view.update(cx, |v, cx| {
            v.toggle_expanded(group_ix, cx);
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 1,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let img_bounds = crate::inline_image::take_recorded_image_bounds();
    let zoom_pill_target = img_bounds
        .last()
        .expect("visible inline image bounds")
        .bottom_right()
        - gpui::point(px(16.), px(14.));

    // 1. Plain ScrollEvent over the inline image zoom pill corner must STILL scroll the chat list!
    let before_pill_scroll = view.read_with(cx, |v, _| v.current_scroll_y());
    cx.simulate_event(gpui::ScrollEvent {
        position: zoom_pill_target,
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-80.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let after_pill_scroll = view.read_with(cx, |v, _| v.current_scroll_y());
    assert!(
        after_pill_scroll > before_pill_scroll + px(20.),
        "plain scroll over zoom pill must scroll chat list: before={before_pill_scroll:?}, after={after_pill_scroll:?}"
    );

    // 2. Trackpad gesture sequence (`Started` -> multi `Moved` -> `Ended`) scrolls all the way to bottom.
    let vp = view.read_with(cx, |v, _| v.list_state.viewport_bounds());
    cx.simulate_event(gpui::ScrollEvent {
        position: vp.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Started,
        source: gpui::ScrollSource::Pointer,
    });
    for _ in 0..12 {
        cx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(-120.))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.simulate_event(gpui::ScrollEvent {
        position: vp.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(0.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Ended,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    assert!(
        view.read_with(cx, |v, _| v.is_at_bottom()),
        "trackpad scroll after bottom-aligned tool expansion must reach bottom"
    );
}

#[gpui::test]
fn test_scroll_over_composer_image_remove_button_scrolls_chat(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let mut png = Vec::new();
    image::RgbaImage::from_pixel(120, 120, image::Rgba([80, 140, 200, 255]))
        .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode png");

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.model.begin_user_and_agent_turn("scroll test");
        let sid = v.model.session_id.clone();
        for i in 0..80 {
            v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(format!("Paragraph line {i}\n\n")),
                ))),
            ));
        }
        v.model.finish_acp_turn("end_turn");

        v.input_state.update(cx, |inp, cx| {
            inp.insert_image_bytes(png, "image/png", gpui::ImageFormat::PNG, window, cx);
        });

        let total = v.model.items.len() + 1;
        v.list_state =
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Bottom, px(100.))
                .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = false;
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let rm_bounds = cx
        .debug_bounds("prompt-img-rm")
        .expect("composer image remove button bounds");
    let before = view.read_with(cx, |v, _| v.current_scroll_y());
    assert!(
        before > px(0.),
        "chat should overflow at bottom before testing scroll over prompt-img-rm: before={before:?}"
    );
    cx.simulate_event(gpui::ScrollEvent {
        position: rm_bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let after = view.read_with(cx, |v, _| v.current_scroll_y());
    assert!(
        after < before - px(20.),
        "scroll over composer image remove button must scroll chat list: before={before:?}, after={after:?}"
    );
}

#[gpui::test]
fn test_set_tool_mb_theme_remeasures_cached_row_and_session_reset_clears_row_cache(
    cx: &mut TestAppContext,
) {
    use crate::model::{AuthorRole, ChatBlockItem, TextKind, ToolBadge, ToolCallBlock, ToolStatus};
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    cx.update(aera_multibuffer::init);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.model.items.push(
            ChatBlockItem::text(1, 1, AuthorRole::User, TextKind::Paragraph, "inspect", None)
                .with_turn_bounds(true, true),
        );
        let mut tool_item = ChatBlockItem::tool_call(
            2,
            2,
            ToolCallBlock {
                tool_id: "tc-mb-theme".into(),
                badge: ToolBadge::Read,
                status: ToolStatus::Completed,
                title: "Read src/lib.rs".into(),
                file_path: None,
                detail: "line 1\nline 2\nline 3\nline 4\nline 5\nline 6".to_string(),
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 1,
            },
        )
        .with_turn_bounds(true, false);
        tool_item.expanded = true;
        v.model.items.push(tool_item);
        v.model.items.push(
            ChatBlockItem::text(
                3,
                2,
                AuthorRole::Agent,
                TextKind::Paragraph,
                "after tool",
                None,
            )
            .with_turn_bounds(false, true),
        );
        let total = v.model.items.len() + 1;
        v.list_state =
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Top, px(100.))
                .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = true;
        v
    });
    let cx = &mut cx;

    let height_before = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.render_cache.row_cache.slot_entity_id(2).is_some(),
            "expanded tool row should be cached before theme change"
        );
        v.row_bounds(1).expect("tool row bounds before").size.height
    });

    // Increasing tool_mb_theme.line_height bumps style_epoch without explicit remeasure_items:
    // CachedRowContentKey::affects_layout must drop the stale cached height on draw 1.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let mut taller = (*v.render_cache.tool_mb_theme).clone();
            taller.line_height += 16.0;
            v.set_tool_mb_theme(Arc::new(taller), cx);
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let r_tool = v.row_bounds(1).expect("tool row bounds after");
        let r_next = v.row_bounds(2).expect("next row bounds after");
        assert!(
            r_tool.size.height > height_before + px(40.),
            "set_tool_mb_theme must invalidate cached height: before={height_before:?}, after={:?}",
            r_tool.size.height
        );
        assert!(
            r_next.top() >= r_tool.bottom() - px(0.5),
            "following row ({r_next:?}) must not overlap resized tool row ({r_tool:?})"
        );
    });

    // Repopulate cache on draw 2, then verify clear_for_session_reset clears row_cache too.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx).render_cache.row_cache.cached_slot_count() >= 3,
            "row_cache should repopulate on next frame"
        );
        view.update(cx, |v, cx| {
            v.render_cache.clear_for_session_reset(&mut *cx);
            assert_eq!(
                v.render_cache.row_cache.cached_slot_count(),
                0,
                "clear_for_session_reset must clear row_cache"
            );
        });
    });
}

#[gpui::test]
fn test_scroll_bypasses_row_cache_slots_and_preserves_shaped_text_cache(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.list_state = crate::chat_list::ChatListState::new(1, gpui::ListAlignment::Top, px(100.))
            .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = true;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    let (first_id, tail_id) = cx.update(|window, cx| {
        let ids = view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state.update(cx, |input, cx| {
                input.set_value("scroll test prompt", cx);
            });
            v.submit_input(cx);
            for i in 0..80 {
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        sid.clone(),
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(format!(
                                "Paragraph {i:02} with enough words to exercise shaping cache.\n\n"
                            )),
                        ))),
                    )),
                    cx,
                );
            }
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: v.model.items.len() - 1,
                offset_in_item: px(0.),
            });
            (
                v.model.items[0].id,
                v.model.items[v.model.items.len() - 1].id,
            )
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        ids
    });

    // Stationary draw settled near tail: tail row is cached, first row is off-screen.
    let shaped_count_before = cx.update(|_window, cx| {
        let v = view.read(cx);
        assert!(v.render_cache.row_cache.slot_entity_id(tail_id).is_some());
        assert!(v.render_cache.row_cache.slot_entity_id(first_id).is_none());
        let sc = v.render_cache.shaped_texts.borrow().len();
        assert!(
            sc > 0,
            "expected ShapedTextCache entries after initial draw"
        );
        sc
    });

    // Scroll to the top item: is_scrolling == true must bypass CachedChatRowView creation for item 0,
    // while populating ShapedTextCache for newly shaped rows.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.render_cache.row_cache.slot_entity_id(first_id).is_none(),
            "active scroll frame must bypass CachedChatRowView slot allocation"
        );
        assert!(
            v.render_cache.shaped_texts.borrow().len() > shaped_count_before,
            "scrolling should populate ShapedTextCache"
        );
    });

    // Next stationary draw settles row_cache for visible rows around item 0,
    // then the following stationary draw hits reuse_prepaint (render_count == 1).
    cx.update(|window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.render_cache.row_cache.slot_entity_id(first_id).is_some(),
            "first stationary frame after scroll should populate row_cache"
        );
        assert_eq!(
            v.render_cache.row_cache.slot_render_count(first_id),
            Some(1)
        );
    });

    cx.update(|window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert_eq!(
            v.render_cache.row_cache.slot_render_count(first_id),
            Some(1),
            "settled stationary frame must hit GPUI reuse_prepaint"
        );
    });
}

#[gpui::test]
fn test_interactive_scroll_cooldown_avoids_one_frame_cache_thrashing(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (cmd_tx, _cmd_rx) = async_channel::unbounded();
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.list_state =
            crate::chat_list::ChatListState::new(1, gpui::ListAlignment::Bottom, px(100.))
                .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = false;
        v.acp.cmd_tx = Some(cmd_tx);
        v.acp.is_acp = true;
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let sid = v.model.session_id.clone();
            v.input_state.update(cx, |input, cx| {
                input.set_value("cooldown test", cx);
            });
            v.submit_input(cx);
            for i in 0..80 {
                v.handle_acp_event(
                    AcpEvent::Notification(SessionNotification::new(
                        sid.clone(),
                        SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                            TextContent::new(format!("Cooldown paragraph {i:02}.\n\n")),
                        ))),
                    )),
                    cx,
                );
            }
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "end_turn".to_string(),
                },
                cx,
            );
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Clear row_cache slots above viewport and simulate an upward trackpad ScrollEvent.
    let vp = view.read_with(cx, |v, _| v.list_state.viewport_bounds());
    let uncovered_id = view.read_with(cx, |v, _| v.model.items[40].id);
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: 42,
                offset_in_item: px(10.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
        view.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
    });
    assert!(
        view.read_with(cx, |v, _| v
            .render_cache
            .row_cache
            .slot_entity_id(uncovered_id)
            .is_none()),
        "item 40 above viewport should not be cached yet"
    );

    cx.simulate_event(gpui::ScrollEvent {
        position: vp.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(120.))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| window.draw(cx).clear(cx));

    // A 1-frame stationary pause within the interactive cooldown must keep bypassing row_cache
    // so trackpad micro-pauses do not allocate and immediately discard CachedChatRowView entities.
    cx.update(|window, cx| {
        view.update(cx, |_, cx| cx.notify());
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.render_cache
                .row_cache
                .slot_entity_id(uncovered_id)
                .is_none(),
            "1-frame pause during interactive scroll cooldown must not allocate row_cache slots"
        );
    });

    // Once interactive cooldown expires, the stationary draw populates row_cache cleanly.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.expire_interactive_scroll_cooldown_for_test();
            cx.notify();
        });
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.render_cache
                .row_cache
                .slot_entity_id(uncovered_id)
                .is_some(),
            "stationary draw after cooldown expiry should populate row_cache"
        );
        assert_eq!(
            v.render_cache.row_cache.slot_render_count(uncovered_id),
            Some(1)
        );
    });
}

#[gpui::test]
fn test_scroll_up_across_unmeasured_short_and_tall_rows_preserves_viewport_anchor(
    cx: &mut TestAppContext,
) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model = crate::model::ChatSessionModel::default();
        v.model.begin_user_and_agent_turn("mixed unmeasured scroll");
        let sid = v.model.session_id.clone();

        // Start with several tall paragraphs (>120px) above expanded compact tool rows (~21px).
        for i in 0..8 {
            v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(format!(
                        "Tall paragraph {i:02} with plenty of wrapped lines so its measured height                          far exceeds the forty-eight pixel default item estimate used for unmeasured rows.\n\n"
                    )),
                ))),
            ));
        }
        for i in 0..40 {
            v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::ToolCall(
                    ToolCall::new(format!("tc-short-{i}"), format!("read src/file_{i}.rs"))
                        .kind(ToolKind::Read)
                        .status(ToolCallStatus::Completed),
                ),
            ));
        }
        for i in 0..16 {
            v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(format!("Tail paragraph {i:02} at the bottom.\n\n")),
                ))),
            ));
        }
        v.model.finish_acp_turn("end_turn");

        let group_ix = v
            .model
            .items
            .iter()
            .position(|b| b.kind() == BlockKind::ToolGroup)
            .expect("tool group");
        let ops = v.model.toggle_expanded(group_ix);
        let _ = ops;

        let total = v.model.items.len() + 1;
        v.list_state =
            crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Bottom, px(100.))
                .with_uniform_item_height(px(48.));
        v.scroll.is_top_aligned = false;
        v
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Pick a measured top-visible item near the boundary and scroll up by >100px (overdraw)
    // across unmeasured compact tool rows (~21px) and then across unmeasured tall paragraphs.
    let vp = view.read_with(cx, |v, _| v.list_state.viewport_bounds());
    for step_delta in [px(160.), px(240.), px(240.)] {
        let (anchor_ix, before_top_y) = view.read_with(cx, |v, _| {
            let bounds = v.selection_state.rendered_row_bounds.borrow();
            let &(ix, b) = bounds
                .iter()
                .filter(|(_, b)| b.bottom() > vp.top() + px(2.))
                .min_by_key(|(ix, _)| *ix)
                .expect("visible top anchor row");
            (ix, b.top())
        });

        cx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), step_delta)),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Started,
            source: gpui::ScrollSource::Pointer,
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let after_top_y = view.read_with(cx, |v, _| {
            v.row_bounds(anchor_ix)
                .expect("anchor row should remain visible after upward scroll")
                .top()
        });
        let expected_top_y = before_top_y + step_delta;
        assert!(
            (after_top_y - expected_top_y).abs() <= px(1.5),
            "upward scroll across unmeasured rows jumped! step={step_delta:?},              before={before_top_y:?}, expected={expected_top_y:?}, actual={after_top_y:?}"
        );
    }
}

#[gpui::test]
fn test_inline_image_notifies_cached_row_view_and_appears_immediately(cx: &mut TestAppContext) {
    use crate::inline_image::InlineImage;
    use crate::text_input::PromptPart;
    use std::io::Cursor;
    use std::sync::Arc;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let rgba = image::RgbaImage::from_pixel(1200, 800, image::Rgba([20, 140, 220, 255]));
    let mut png = Vec::new();
    rgba.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode png");
    let gpui_image = Arc::new(gpui::Image::from_bytes(gpui::ImageFormat::PNG, png.clone()));
    let image_id = gpui_image.id();

    let (view, mut window_cx) = cx.add_window_view(ChatView::new);
    let window_cx = &mut window_cx;

    // Populate the image turn AFTER initial window creation, then draw two frames
    // BEFORE background decode finishes: frame 1 measures the row and starts async
    // decoding; frame 2 wraps the still-loading row in `CachedChatRowView`.
    let (img_item_id, slot_id_before, renders_before) = window_cx.update(|window, cx| {
        let img_item_id = view.update(cx, |v, cx| {
            v.model = crate::model::ChatSessionModel::default();
            v.model
                .begin_user_parts_and_agent_turn(&[PromptPart::Image(InlineImage {
                    id: 1,
                    bytes: png.into(),
                    mime_type: gpui::SharedString::new_static("image/png"),
                    gpui_image,
                    width: 1200,
                    height: 800,
                    zoom: 1.0,
                })]);
            v.model.finish_acp_turn("end_turn");
            let total = v.model.items.len() + 1;
            v.list_state =
                crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Top, px(100.))
                    .with_uniform_item_height(px(48.));
            v.scroll.is_top_aligned = true;
            cx.notify();
            v.model
                .items
                .iter()
                .find(|b| b.kind() == BlockKind::Image)
                .expect("image block")
                .id
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            !v.render_cache
                .inline_images
                .borrow()
                .is_ready(image_id, crate::inline_image::InlineImageQuality::Preview),
            "image should still be decoding before background tasks run"
        );
        let slot_id = v
            .render_cache
            .row_cache
            .slot_entity_id(img_item_id)
            .expect("image row should enter row_cache on frame 2");
        let renders = v
            .render_cache
            .row_cache
            .slot_render_count(img_item_id)
            .expect("slot render count");
        (img_item_id, slot_id, renders)
    });

    // Once background decoding finishes, `BoundedInlineImageCache` must notify the
    // `CachedChatRowView` entity itself so the very next frame repaints the decoded
    // image immediately without scrolling or recreating the row entity.
    window_cx.run_until_parked();
    window_cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        assert!(
            v.render_cache
                .inline_images
                .borrow()
                .is_ready(image_id, crate::inline_image::InlineImageQuality::Preview),
            "image must be decoded and ready after run_until_parked"
        );
        assert_eq!(
            v.render_cache.row_cache.slot_entity_id(img_item_id),
            Some(slot_id_before),
            "row cache slot entity should stay stable to preserve click targets"
        );
        assert!(
            v.render_cache
                .row_cache
                .slot_render_count(img_item_id)
                .expect("slot render count")
                > renders_before,
            "CachedChatRowView must be notified and repainted immediately when image decode finishes"
        );
    });
}

#[gpui::test]
fn test_submitting_composer_image_transfers_decoded_cache_without_flicker(cx: &mut TestAppContext) {
    use std::io::Cursor;

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let rgba = image::RgbaImage::from_pixel(1000, 600, image::Rgba([30, 180, 120, 255]));
    let mut png = Vec::new();
    rgba.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode png");

    let (view, mut window_cx) = cx.add_window_view(ChatView::new);
    let window_cx = &mut window_cx;

    let image_id = window_cx.update(|window, cx| {
        let id = view.update(cx, |v, cx| {
            v.input_state.update(cx, |input, cx| {
                input.insert_image_bytes(
                    png.clone(),
                    "image/png",
                    gpui::ImageFormat::PNG,
                    window,
                    cx,
                );
                input.images()[0].gpui_image.id()
            })
        });
        window.draw(cx).clear(cx);
        id
    });
    // Let PromptInput finish decoding the attached preview image.
    window_cx.run_until_parked();

    // Submit the prompt: decoded RenderImage must transfer synchronously into
    // ChatView's inline_images cache so it is already ready on frame 0 without flicker.
    window_cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.submit_input(cx);
            assert!(
                v.render_cache
                    .inline_images
                    .borrow()
                    .is_ready(image_id, crate::inline_image::InlineImageQuality::Preview),
                "submitted image must already be decoded in ChatView cache before frame 0"
            );
        });
        window.draw(cx).clear(cx);
    });
}

#[gpui::test]
fn test_collapsed_offloaded_tool_row_stays_cached_while_expanded_offloaded_bypasses_cache(
    cx: &mut TestAppContext,
) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let (view, mut window_cx) = cx.add_window_view(ChatView::new);
    let window_cx = &mut window_cx;
    let (collapsed_id, expanded_id) = window_cx.update(|window, cx| {
        let ids = view.update(cx, |v, cx| {
            v.model = crate::model::ChatSessionModel::default();
            let mut collapsed = crate::model::ChatBlockItem::tool_call(
                901,
                1,
                crate::model::ToolCallBlock {
                    tool_id: "offloaded-collapsed".into(),
                    badge: crate::model::ToolBadge::Run,
                    status: crate::model::ToolStatus::Completed,
                    title: "Run tests".into(),
                    file_path: None,
                    detail: String::new(),
                    diffs: Vec::new(),
                    body_blob: Some("deadbeef".to_string()),
                    content_revision: 0,
                },
            )
            .with_turn_bounds(true, false);
            collapsed.expanded = false;

            let mut expanded = crate::model::ChatBlockItem::tool_call(
                902,
                1,
                crate::model::ToolCallBlock {
                    tool_id: "offloaded-expanded".into(),
                    badge: crate::model::ToolBadge::Run,
                    status: crate::model::ToolStatus::Completed,
                    title: "Run lint".into(),
                    file_path: None,
                    detail: String::new(),
                    diffs: Vec::new(),
                    body_blob: Some("cafebabe".to_string()),
                    content_revision: 0,
                },
            )
            .with_turn_bounds(false, true);
            expanded.expanded = true;

            v.model.items = vec![collapsed, expanded];
            let total = v.model.items.len() + 1;
            v.list_state =
                crate::chat_list::ChatListState::new(total, gpui::ListAlignment::Top, px(100.))
                    .with_uniform_item_height(px(32.));
            v.scroll.is_top_aligned = true;
            cx.notify();
            (901u64, 902u64)
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        ids
    });

    window_cx.update(|_, cx| {
        let v = view.read(cx);
        assert!(
            v.render_cache
                .row_cache
                .slot_entity_id(collapsed_id)
                .is_some(),
            "collapsed offloaded tool rows must remain cached in row_cache"
        );
        assert!(
            v.render_cache
                .row_cache
                .slot_entity_id(expanded_id)
                .is_none(),
            "expanded offloaded tool rows must bypass row_cache until body loads"
        );
    });
}

#[gpui::test]
fn test_repro_text_and_image_jitter_after_submit(cx: &mut TestAppContext) {
    use crate::model::BlockKind;
    use crate::turn_diff::{EditedFilesSummary, TurnDiffBackend, TurnDiffSnapshot};
    use agent_client_protocol::v1::schema::{
        ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
    };
    use gpui::{EntityInputHandler as _, TestBackgroundExecutorExt as _};
    use std::io::Cursor;
    use std::path::Path;
    use std::sync::Arc;

    struct SlowCheckpointBackend;
    impl TurnDiffBackend for SlowCheckpointBackend {
        fn capture_snapshot(&self, _working_dir: &Path) -> Option<TurnDiffSnapshot> {
            Some(TurnDiffSnapshot::new(7u64))
        }
        fn compute_summary(
            &self,
            _working_dir: &Path,
            _snapshot: &TurnDiffSnapshot,
        ) -> Option<EditedFilesSummary> {
            None
        }
        fn revert_turn(&self, _: Option<&Path>, _: &mut EditedFilesSummary) -> bool {
            false
        }
        fn restore_turn(&self, _: Option<&Path>, _: &mut EditedFilesSummary) -> bool {
            false
        }
    }

    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);

    let rgba = image::RgbaImage::from_pixel(1000, 620, image::Rgba([60, 120, 180, 255]));
    let mut png = Vec::new();
    rgba.write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .expect("encode png");

    // Test RIGHT across the 1004px overflow boundary (Top -> Bottom transition)
    // plus char-by-char streaming, image zoom, and non-1.0 theme zoom.
    for (label, extra_lines, img_zoom, rem_size, stream_chunks) in [
        ("cross_100_lines20", 20usize, 1.0_f32, 14.0_f32, true),
        ("cross_100_lines21", 21usize, 1.0_f32, 14.0_f32, true),
        ("cross_100_lines22", 22usize, 1.0_f32, 14.0_f32, true),
        ("cross_100_lines24", 24usize, 1.0_f32, 14.0_f32, true),
        ("cross_zoom_135_l17", 17usize, 1.35_f32, 14.0_f32, true),
        ("cross_rem_110_l21", 21usize, 1.0_f32, 15.4_f32, true),
    ] {
        let (view, mut wcx) = cx.add_window_view(|window, cx| {
            window.set_rem_size(px(rem_size));
            let mut v = ChatView::new(window, cx);
            v.turn_diff.backend = Some(Arc::new(SlowCheckpointBackend));
            v.turn_diff.working_dir = Some(std::env::temp_dir());
            v.model.items.clear();
            v.list_state =
                crate::chat_list::ChatListState::new(1, gpui::ListAlignment::Top, px(100.));
            v.scroll.is_top_aligned = true;
            if extra_lines > 0 {
                let text = (0..extra_lines)
                    .map(|i| format!("Line {i} padding to sit right near viewport overflow."))
                    .collect::<Vec<_>>()
                    .join("\n");
                let (_, ops) = v
                    .model
                    .begin_user_parts_and_agent_turn(&[crate::text_input::PromptPart::Text(text)]);
                v.apply_ops(ops);
                let ops = v.model.finish_acp_turn("end_turn");
                v.apply_ops(ops);
            }
            v
        });
        let wcx = &mut wcx;

        wcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.input_state.update(cx, |input, cx| {
                    input.set_value("камера\n", cx);
                    input.insert_image_bytes(
                        png.clone(),
                        "image/png",
                        gpui::ImageFormat::PNG,
                        window,
                        cx,
                    );
                    if (img_zoom - 1.0).abs() > 0.01 {
                        let img_id = input.images()[0].id;
                        input.zoom_image_by(img_id, img_zoom, 0.0, cx);
                    }
                    input.replace_text_in_range(
                        None,
                        "\nдавай сделаем управление камерой вот как в daz\nочень удобно вращать, нажимать на front сторону менять\nпотом на лупу увеличивать\nну я думаю ты сделаешь четко",
                        window,
                        cx,
                    );
                });
            });
            window.draw(cx).clear(cx);
        });
        wcx.run_until_parked();

        let mut samples: Vec<(String, String)> = Vec::new();
        let snapshot = |samples: &mut Vec<(String, String)>,
                        tag: &str,
                        first_user_ix: usize,
                        user_img_ix: usize,
                        user_tail_ix: usize,
                        wcx: &mut gpui::VisualTestContext| {
            wcx.update(|_, cx| {
                let v = view.read(cx);
                let fmt_b = |ix: usize| {
                    v.row_bounds(ix).map_or_else(
                        || "None".to_string(),
                        |b| {
                            format!(
                                "y={:.2} h={:.2}",
                                f32::from(b.origin.y),
                                f32::from(b.size.height)
                            )
                        },
                    )
                };
                let comp_ix = v.model.items.len();
                samples.push((
                    tag.to_string(),
                    format!(
                        "top={} first=[{}] img=[{}] tail=[{}] comp=[{}] vp_h={:.1} sy={:.2} my={:.2}",
                        v.scroll.is_top_aligned,
                        fmt_b(first_user_ix),
                        fmt_b(user_img_ix),
                        fmt_b(user_tail_ix),
                        fmt_b(comp_ix),
                        f32::from(v.list_state.viewport_bounds().size.height),
                        f32::from(v.current_scroll_y()),
                        f32::from(v.list_state.max_offset_for_scrollbar().y),
                    ),
                ));
            });
        };

        let (first_user_ix, user_img_ix, user_tail_ix) = wcx.update(|window, cx| {
            let idxs = view.update(cx, |v, cx| {
                let start_len = v.model.items.len();
                v.submit_input(cx);
                let u_first = start_len;
                let u_img = v.model.items[start_len..]
                    .iter()
                    .position(|b| b.kind() == BlockKind::Image)
                    .map(|p| start_len + p)
                    .expect("image block");
                let u_tail = v.model.items[u_img + 1..]
                    .iter()
                    .position(|b| b.kind() == BlockKind::Text)
                    .map(|p| u_img + 1 + p)
                    .expect("tail text block");
                (u_first, u_img, u_tail)
            });
            window.draw(cx).clear(cx);
            idxs
        });
        snapshot(
            &mut samples,
            "f0_submit",
            first_user_ix,
            user_img_ix,
            user_tail_ix,
            wcx,
        );
        wcx.run_until_parked_with_frame();
        snapshot(
            &mut samples,
            "f1_parked",
            first_user_ix,
            user_img_ix,
            user_tail_ix,
            wcx,
        );
        wcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        snapshot(
            &mut samples,
            "f2_draw",
            first_user_ix,
            user_img_ix,
            user_tail_ix,
            wcx,
        );

        for i in 0..3 {
            wcx.executor()
                .advance_clock(std::time::Duration::from_millis(84));
            wcx.run_until_parked_with_frame();
            snapshot(
                &mut samples,
                &format!("f_tick_{i}"),
                first_user_ix,
                user_img_ix,
                user_tail_ix,
                wcx,
            );
        }

        if stream_chunks {
            for (ci, chunk) in ["Сделаю ", "управление ", "камерой\n", "как в Daz."]
                .into_iter()
                .enumerate()
            {
                wcx.update(|_, cx| {
                    view.update(cx, |v, cx| {
                        let sid = v.model.session_id.clone();
                        v.handle_acp_event(
                            crate::acp_client::AcpEvent::Notification(SessionNotification::new(
                                SessionId::new(sid.0.clone()),
                                SessionUpdate::AgentMessageChunk(ContentChunk::new(
                                    ContentBlock::Text(TextContent::new(chunk)),
                                )),
                            )),
                            cx,
                        );
                    });
                });
                wcx.run_until_parked_with_frame();
                snapshot(
                    &mut samples,
                    &format!("f_msg_{ci}"),
                    first_user_ix,
                    user_img_ix,
                    user_tail_ix,
                    wcx,
                );
            }
        }

        // Assert zero single-frame snap/jitter between submit frame 0, parked frame 1, and idle frames.
        let parse_y = |line: &str, prefix: &str| -> f32 {
            let start = line.find(prefix).expect("prefix present") + prefix.len();
            let rest = &line[start..];
            let end = rest.find(' ').expect("space after y");
            rest[..end].parse::<f32>().expect("valid y float")
        };
        let (f0_tag, f0_line) = &samples[0];
        let f0_img_y = parse_y(f0_line, "img=[y=");
        let f0_tail_y = parse_y(f0_line, "tail=[y=");
        for (tag, line) in &samples[1..=5] {
            let img_y = parse_y(line, "img=[y=");
            let tail_y = parse_y(line, "tail=[y=");
            assert!(
                (img_y - f0_img_y).abs() < 0.5 && (tail_y - f0_tail_y).abs() < 0.5,
                "{label}: vertical jitter between {f0_tag} (img_y={f0_img_y}, tail_y={f0_tail_y}) and {tag} (img_y={img_y}, tail_y={tail_y})\n  {f0_tag}: {f0_line}\n  {tag}: {line}"
            );
        }
    }
}
