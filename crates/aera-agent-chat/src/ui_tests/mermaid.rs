use std::fmt::Write as _;

use agent_client_protocol::v1::schema::{
    ContentBlock, ContentChunk, SessionId, SessionNotification, SessionUpdate, TextContent,
};
use gpui::{
    Modifiers, PinchEvent, ScrollDelta, ScrollEvent, ScrollSource, TestAppContext,
    TestBackgroundExecutorExt as _, TouchPhase, point, px,
};

use crate::chat_view::ChatView;
use crate::model::{BlockKind, ListOp};
use crate::text_input;
use crate::theme::ChatTheme;

#[gpui::test]
fn test_mermaid_streaming_fence_render_toggle_zoom_and_theme_prune(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    let diagram_src = "flowchart LR\n  A[Start] --> B[Ship]";
    let sid = SessionId::new("s-mermaid");

    // 1. Streaming an unclosed ```mermaid fence keeps it as code and does NOT spawn merman.
    let mermaid_item_id = cx.update(|window, cx| {
        let id = view.update(cx, |v, _| {
            let (_, mut ops) = v.model.begin_user_and_agent_turn("Draw a flow");
            ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(format!("```mermaid 120\n{diagram_src}")),
                ))),
            )));
            v.apply_ops(ops);
            v.model
                .items
                .iter()
                .rev()
                .find(|b| b.kind() == BlockKind::Code)
                .expect("streaming code item")
                .id
        });
        window.draw(cx).clear(cx);
        id
    });
    cx.run_until_parked();

    view.read_with(cx, |v, _| {
        let code_blk = v
            .model
            .items
            .iter()
            .find(|b| b.id == mermaid_item_id)
            .and_then(|b| b.as_code())
            .expect("code block");
        assert!(!code_blk.fence_closed, "open fence must remain unclosed");
        assert!(
            !v.mermaid_cache_has_entry_for_code_for_test(diagram_src, 120),
            "incomplete mermaid fence must not invoke merman"
        );
    });

    // 2. Closing the fence triggers async Mermaid render & remeasures following rows.
    let follow_ix = cx.update(|window, cx| {
        let follow_ix = view.update(cx, |v, _| {
            let mut ops = v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new("\n```\n\nDone!"),
                ))),
            ));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            v.model.items.len() - 1
        });
        window.draw(cx).clear(cx);
        follow_ix
    });

    cx.run_until_parked();
    let follow_before_zoom = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx)
            .row_bounds(follow_ix)
            .expect("follow row bounds after ready")
    });

    view.read_with(cx, |v, _| {
        let code_blk = v
            .model
            .items
            .iter()
            .find(|b| b.id == mermaid_item_id)
            .and_then(|b| b.as_code())
            .expect("closed code block");
        assert!(code_blk.fence_closed);
        assert!(matches!(
            v.mermaid_status_for_test(mermaid_item_id),
            Some(aera_mermaid::MermaidRenderStatus::Ready { .. })
        ));
    });

    let vp_selector: &'static str =
        Box::leak(format!("chat-mermaid-viewport-{mermaid_item_id}").into_boxed_str());
    let vp_bounds = cx
        .debug_bounds(vp_selector)
        .expect("mermaid viewport bounds");
    assert!(f32::from(vp_bounds.size.width) > 40.0);
    assert!(f32::from(vp_bounds.size.height) > 20.0);

    // 3. Trackpad PinchEvent zooms smoothly from 1.0 (even with small deltas) and debounces rerasterization.
    for _ in 0..3 {
        cx.simulate_event(PinchEvent {
            position: vp_bounds.center(),
            delta: 0.018,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        });
    }
    let zoom_after_small_pinch = view.read_with(cx, |v, _| {
        v.mermaid_state_snapshot_for_test(mermaid_item_id)
            .expect("mermaid view state after small pinch")
            .1
    });
    assert!(
        zoom_after_small_pinch > 1.04,
        "small incremental pinch steps starting at 1.0 must zoom smoothly, got {zoom_after_small_pinch}"
    );
    cx.simulate_event(PinchEvent {
        position: vp_bounds.center(),
        delta: 0.25,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    cx.simulate_event(PinchEvent {
        position: vp_bounds.center(),
        delta: 0.0,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Ended,
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let zoom_after_pinch = view.read_with(cx, |v, _| {
        let (_, zoom) = v
            .mermaid_state_snapshot_for_test(mermaid_item_id)
            .expect("mermaid view state after pinch");
        assert!(zoom > 1.25, "expected pinch to zoom in, got {zoom}");
        assert!(matches!(
            v.mermaid_status_for_test(mermaid_item_id),
            Some(aera_mermaid::MermaidRenderStatus::Ready {
                rasterized_scale,
                ..
            }) if (rasterized_scale - zoom).abs() < 0.02
        ));
        zoom
    });

    // Cmd+Scroll also zooms further cleanly.
    cx.simulate_event(ScrollEvent {
        position: vp_bounds.center(),
        delta: ScrollDelta::Lines(point(0.0, 5.0)),
        modifiers: Modifiers {
            platform: true,
            ..Modifiers::default()
        },
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    let follow_after_zoom = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx)
            .row_bounds(follow_ix)
            .expect("follow row bounds after zoom")
    });
    let vp_bounds_after_zoom = cx
        .debug_bounds(vp_selector)
        .expect("mermaid viewport bounds after zoom");
    assert!(
        f32::from(vp_bounds_after_zoom.size.height) > f32::from(vp_bounds.size.height) + 10.0
            || follow_after_zoom.origin.y > follow_before_zoom.origin.y + px(10.0),
        "zooming Mermaid diagram should grow viewport and remeasure list row"
    );

    view.read_with(cx, |v, _| {
        let (showing_code, zoom) = v
            .mermaid_state_snapshot_for_test(mermaid_item_id)
            .expect("mermaid view state");
        assert!(!showing_code);
        assert!(
            zoom > zoom_after_pinch + 0.05,
            "expected Cmd+Scroll to zoom past pinch ({zoom_after_pinch}), got {zoom}"
        );
        assert!(matches!(
            v.mermaid_status_for_test(mermaid_item_id),
            Some(aera_mermaid::MermaidRenderStatus::Ready {
                rasterized_scale,
                ..
            }) if (rasterized_scale - zoom).abs() < 0.02
        ));
    });

    // 4. Toggle Diagram <-> Code cleanly removes and restores diagram viewport.
    view.update(cx, |v, cx| {
        v.render_cache
            .mermaid_states
            .borrow_mut()
            .entry(mermaid_item_id)
            .or_default()
            .showing_code = true;
        v.remeasure_item_by_id(mermaid_item_id);
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds(vp_selector).is_none(),
        "Code mode should hide diagram viewport"
    );

    view.update(cx, |v, cx| {
        v.render_cache
            .mermaid_states
            .borrow_mut()
            .entry(mermaid_item_id)
            .or_default()
            .showing_code = false;
        v.remeasure_item_by_id(mermaid_item_id);
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds(vp_selector).is_some(),
        "Diagram mode should restore diagram viewport"
    );

    // 5. Switching theme schedules new themed render and prunes old theme entries cleanly.
    let old_fp = view.read_with(cx, |v, _| v.render_cache.mermaid_theme_fingerprint);
    view.update(cx, |v, cx| {
        let mut light = ChatTheme::vesper();
        light.is_dark = false;
        light.bg = gpui::rgb(0xFFFFFF).into();
        light.surface = gpui::rgb(0xF5F5F5).into();
        v.set_theme(light, cx);
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert!(
            matches!(
                v.mermaid_status_for_test(mermaid_item_id),
                Some(aera_mermaid::MermaidRenderStatus::Pending {
                    fallback: Some(_)
                })
            ),
            "theme switch must keep the prior themed image as fallback until the new render completes"
        );
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        assert_ne!(v.render_cache.mermaid_theme_fingerprint, old_fp);
        assert!(matches!(
            v.mermaid_status_for_test(mermaid_item_id),
            Some(aera_mermaid::MermaidRenderStatus::Ready { .. })
        ));
        let old_key = aera_mermaid::MermaidDiagramKey::new(diagram_src, 120, old_fp);
        assert!(
            v.render_cache.mermaid.borrow().get(&old_key).is_none(),
            "old theme cache entry must be pruned once new render finishes"
        );
    });
}

#[gpui::test]
fn test_mermaid_wide_and_narrow_horizontal_scroll(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;

    let wide_src = "flowchart LR\n  N1[Ingestion Gateway] --> N2[Tokenizer] --> N3[Lexer] --> N4[Parser] --> N5[AST Builder] --> N6[Planner] --> N7[Optimizer] --> N8[Scheduler] --> N9[Executor] --> N10[Cache] --> N11[Renderer] --> N12[Compositor] --> N13[Encoder] --> N14[Display]";
    let narrow_src = "flowchart LR\n  A[Start] --> B[End]";
    let sid = SessionId::new("s-mermaid-scroll");
    cx.simulate_resize(gpui::size(px(1024.), px(768.)));
    cx.run_frame();

    let (wide_id, narrow_id) = cx.update(|window, cx| {
        let ids = view.update(cx, |v, _| {
            let mut extra_text = String::new();
            for i in 0..80 {
                let _ = writeln!(
                    extra_text,
                    "Paragraph line {i} to ensure chat list has ample vertical scroll range.\n"
                );
            }
            let md = format!(
                "```mermaid\n{narrow_src}\n```\n\n```mermaid\n{wide_src}\n```\n\n{extra_text}"
            );
            let (_, mut ops) = v
                .model
                .begin_user_and_agent_turn("Show wide and narrow diagrams");
            ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(md),
                ))),
            )));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);

            let mut code_ids = v
                .model
                .items
                .iter()
                .filter(|b| b.kind() == BlockKind::Code)
                .map(|b| b.id);
            let narrow = code_ids.next().expect("narrow diagram");
            let wide = code_ids.next().expect("wide diagram");
            (wide, narrow)
        });
        window.draw(cx).clear(cx);
        ids
    });

    let narrow_ix = view.read_with(cx, |v, _| {
        v.model
            .items
            .iter()
            .position(|b| b.id == narrow_id)
            .expect("narrow ix")
    });
    let wide_ix = view.read_with(cx, |v, _| {
        v.model
            .items
            .iter()
            .position(|b| b.id == wide_id)
            .expect("wide ix")
    });

    // Scroll to the narrow diagram, draw to spawn its render, finish async raster, draw again.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: narrow_ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (narrow_max_x, _) = view
        .read_with(cx, |v, _| v.mermaid_scroll_metrics_for_test(narrow_id))
        .expect("narrow scroll metrics");
    assert!(
        narrow_max_x <= 0.5,
        "narrow diagram should fit without horizontal overflow, got max_offset.x = {narrow_max_x}"
    );
    let narrow_vp: &'static str =
        Box::leak(format!("chat-mermaid-viewport-{narrow_id}").into_boxed_str());
    let narrow_img: &'static str =
        Box::leak(format!("chat-mermaid-img-{narrow_id}").into_boxed_str());
    let narrow_vp_bounds = cx.debug_bounds(narrow_vp).expect("narrow vp bounds");
    let narrow_img_bounds = cx.debug_bounds(narrow_img).expect("narrow img bounds");
    let left_gap = f32::from(narrow_img_bounds.left() - narrow_vp_bounds.left());
    let right_gap = f32::from(narrow_vp_bounds.right() - narrow_img_bounds.right());
    assert!(
        left_gap >= 0.0 && right_gap >= 0.0 && (left_gap - right_gap).abs() < 4.0,
        "narrow diagram must be horizontally centered (left_gap={left_gap}, right_gap={right_gap})"
    );

    // Scroll to the wide diagram, draw to spawn its render, finish async raster, draw again.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix: wide_ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let wide_vp: &'static str =
        Box::leak(format!("chat-mermaid-viewport-{wide_id}").into_boxed_str());
    let wide_img: &'static str = Box::leak(format!("chat-mermaid-img-{wide_id}").into_boxed_str());
    let wide_vp_bounds = cx.debug_bounds(wide_vp).expect("wide vp bounds");
    let wide_img_bounds = cx.debug_bounds(wide_img).expect("wide img bounds");
    let (wide_max_x, wide_off_x) = view
        .read_with(cx, |v, _| v.mermaid_scroll_metrics_for_test(wide_id))
        .expect("wide scroll metrics");

    assert!(
        wide_max_x > 50.0,
        "wide diagram must overflow horizontally with max_offset.x > 50, got {wide_max_x} (vp={wide_vp_bounds:?}, img={wide_img_bounds:?})"
    );
    assert!(
        wide_off_x.abs() < 1.0,
        "wide diagram should start scrolled at left edge (offset.x={wide_off_x})"
    );
    assert!(
        wide_img_bounds.left() >= wide_vp_bounds.left(),
        "wide diagram left edge must NOT clip negative! vp={wide_vp_bounds:?}, img={wide_img_bounds:?}"
    );
    assert!(
        wide_img_bounds.right() > wide_vp_bounds.right(),
        "wide diagram should extend past right viewport edge before scrolling: vp={wide_vp_bounds:?}, img={wide_img_bounds:?}"
    );

    // Horizontal wheel scroll over diagram scrolls diagram horizontally WITHOUT scrolling parent chat vertically.
    let chat_scroll_before = view.read_with(cx, |v, _| f32::from(v.current_scroll_y()));
    cx.simulate_event(ScrollEvent {
        position: wide_vp_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(-80.0), px(0.0))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let (_, wide_off_x_after_h) = view
        .read_with(cx, |v, _| v.mermaid_scroll_metrics_for_test(wide_id))
        .expect("wide scroll metrics after horiz scroll");
    let chat_scroll_after_h = view.read_with(cx, |v, _| f32::from(v.current_scroll_y()));
    assert!(
        wide_off_x_after_h < -40.0,
        "horizontal scroll should scroll diagram rightwards (negative offset.x), got {wide_off_x_after_h}"
    );
    assert!(
        (chat_scroll_after_h - chat_scroll_before).abs() < 0.5,
        "horizontal scroll inside diagram must not scroll parent chat vertically ({chat_scroll_before} -> {chat_scroll_after_h})"
    );

    // Pinch-to-zoom over an already-scrolled wide diagram updates horizontal anchor & preserves scrollability.
    cx.simulate_event(PinchEvent {
        position: wide_vp_bounds.center(),
        delta: 0.25,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let (wide_max_after_pinch, wide_off_after_pinch) = view
        .read_with(cx, |v, _| v.mermaid_scroll_metrics_for_test(wide_id))
        .expect("wide scroll metrics after pinch");
    assert!(
        wide_max_after_pinch > wide_max_x + 50.0,
        "pinch-zooming wide diagram must grow horizontal scroll range ({wide_max_x} -> {wide_max_after_pinch})"
    );
    assert!(
        wide_off_after_pinch < wide_off_x_after_h,
        "anchored pinch zoom should adjust scroll offset around pinch position ({wide_off_x_after_h} -> {wide_off_after_pinch})"
    );

    // Scrolling all the way to the right brings the right edge cleanly inside the viewport.
    cx.simulate_event(ScrollEvent {
        position: wide_vp_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(-wide_max_after_pinch), px(0.0))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let wide_img_at_end = cx.debug_bounds(wide_img).expect("wide img at end");
    assert!(
        wide_img_at_end.right() <= wide_vp_bounds.right() + px(1.0),
        "scrolling to max_offset must reveal right edge completely: vp={wide_vp_bounds:?}, img={wide_img_at_end:?}"
    );

    // Vertical wheel scroll over diagram still scrolls the parent chat without getting swallowed.
    cx.simulate_event(ScrollEvent {
        position: wide_vp_bounds.center(),
        delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
        modifiers: Modifiers::default(),
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let chat_scroll_after_v = view.read_with(cx, |v, _| f32::from(v.current_scroll_y()));
    assert!(
        (chat_scroll_after_v - chat_scroll_before).abs() > 10.0,
        "vertical wheel scroll over diagram should scroll parent chat ({chat_scroll_before} -> {chat_scroll_after_v})"
    );
}

#[gpui::test]
fn test_mermaid_cursor_anchored_zoom_tracks_mouse_x_and_y(cx: &mut TestAppContext) {
    cx.update(text_input::bind_keys);
    cx.update(crate::chat_view::bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(|window, cx| {
        let mut v = ChatView::new(window, cx);
        v.model.items.clear();
        v.apply_ops(vec![ListOp::Reset(0)]);
        v
    });
    let cx = &mut cx;
    cx.simulate_resize(gpui::size(px(1024.), px(768.)));
    cx.run_frame();

    // Fits comfortably centered inside the ~900px chat viewport at 1.0, and overflows by zoom ~2.2x.
    let src = "flowchart LR\n  A[Alpha Node] --> B[Beta Node] --> C[Gamma Node] --> D[Delta Node] --> E[Epsilon Node]\n  B --> F[Zeta Node]\n  C --> G[Eta Node]";
    let sid = SessionId::new("s-mermaid-anchor");

    let item_id = cx.update(|window, cx| {
        let id = view.update(cx, |v, _| {
            let mut pad = String::new();
            for i in 0..40 {
                let _ = writeln!(pad, "Context line {i} for vertical scroll headroom.\n");
            }
            let md = format!("{pad}\n```mermaid\n{src}\n```\n\n{pad}");
            let (_, mut ops) = v.model.begin_user_and_agent_turn("Zoom anchor");
            ops.extend(v.model.apply_acp_notification(SessionNotification::new(
                sid.clone(),
                SessionUpdate::AgentMessageChunk(ContentChunk::new(ContentBlock::Text(
                    TextContent::new(md),
                ))),
            )));
            ops.extend(v.model.finish_acp_turn("end_turn"));
            v.apply_ops(ops);
            v.model
                .items
                .iter()
                .find(|b| b.kind() == BlockKind::Code)
                .expect("mermaid item")
                .id
        });
        window.draw(cx).clear(cx);
        id
    });

    let item_ix = view.read_with(cx, |v, _| {
        v.model
            .items
            .iter()
            .position(|b| b.id == item_id)
            .expect("item ix")
    });

    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.list_state.scroll_to(gpui::ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let img_sel: &'static str = Box::leak(format!("chat-mermaid-img-{item_id}").into_boxed_str());
    let (max_x_init, off_x_init) = view
        .read_with(cx, |v, _| v.mermaid_scroll_metrics_for_test(item_id))
        .expect("initial scroll metrics");
    assert!(
        max_x_init <= 0.5,
        "diagram must fit initially (got max_x={max_x_init})"
    );
    assert!(off_x_init.abs() < 0.5);

    // 1. Pinch zoom IN on the RIGHT-BOTTOM side of the centered diagram so it overflows.
    let img_b0 = cx.debug_bounds(img_sel).expect("img bounds at 1.0");
    let right_anchor = point(img_b0.right() - px(14.0), img_b0.bottom() - px(12.0));
    for _ in 0..3 {
        cx.simulate_event(PinchEvent {
            position: right_anchor,
            delta: 0.30,
            modifiers: Modifiers::default(),
            phase: TouchPhase::Moved,
        });
    }
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let (max_x_right, off_x_right) = view
        .read_with(cx, |v, _| v.mermaid_scroll_metrics_for_test(item_id))
        .expect("scroll metrics after right zoom");
    assert!(
        max_x_right > 40.0,
        "diagram must overflow after zoom (img_b0={img_b0:?}, max_x_right={max_x_right})"
    );
    assert!(
        off_x_right < -25.0,
        "zooming right side of centered diagram must scroll rightward (negative offset.x), got {off_x_right}"
    );

    // 2. While overflowing, place cursor at interior point and zoom in & back out; exact (X, Y)
    // diagram coordinate under the cursor must stay stationary within 2.5px.
    let img_b1 = cx
        .debug_bounds(img_sel)
        .expect("img bounds before interior zoom");
    let vp_sel: &'static str =
        Box::leak(format!("chat-mermaid-viewport-{item_id}").into_boxed_str());
    let vp_b1 = cx.debug_bounds(vp_sel).expect("vp bounds");
    let interior_anchor = point(
        vp_b1.left() + vp_b1.size.width * 0.65,
        img_b1.top() + img_b1.size.height * 0.75,
    );
    let norm_x_before = f32::from(interior_anchor.x - img_b1.left()) / f32::from(img_b1.size.width);
    let norm_y_before = f32::from(interior_anchor.y - img_b1.top()) / f32::from(img_b1.size.height);

    cx.simulate_event(PinchEvent {
        position: interior_anchor,
        delta: 0.25,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let img_b2 = cx
        .debug_bounds(img_sel)
        .expect("img bounds after interior zoom");
    let tracked_x = img_b2.left() + img_b2.size.width * norm_x_before;
    let tracked_y = img_b2.top() + img_b2.size.height * norm_y_before;
    assert!(
        (f32::from(tracked_x) - f32::from(interior_anchor.x)).abs() < 2.5,
        "cursor X point drifted on zoom in: expected {:?}, got {tracked_x:?}",
        interior_anchor.x
    );
    assert!(
        (f32::from(tracked_y) - f32::from(interior_anchor.y)).abs() < 2.5,
        "cursor Y point drifted on zoom in: expected {:?}, got {tracked_y:?}",
        interior_anchor.y
    );

    // Zoom back out at the exact same cursor position.
    cx.simulate_event(PinchEvent {
        position: interior_anchor,
        delta: -0.20,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let img_b3 = cx.debug_bounds(img_sel).expect("img bounds after zoom out");
    let tracked_x_out = img_b3.left() + img_b3.size.width * norm_x_before;
    let tracked_y_out = img_b3.top() + img_b3.size.height * norm_y_before;
    assert!(
        (f32::from(tracked_x_out) - f32::from(interior_anchor.x)).abs() < 2.5,
        "cursor X point drifted on zoom out: expected {:?}, got {tracked_x_out:?}",
        interior_anchor.x
    );
    assert!(
        (f32::from(tracked_y_out) - f32::from(interior_anchor.y)).abs() < 2.5,
        "cursor Y point drifted on zoom out: expected {:?}, got {tracked_y_out:?}",
        interior_anchor.y
    );
}
