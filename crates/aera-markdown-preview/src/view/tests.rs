use super::*;
use gpui::TestAppContext;

#[gpui::test]
fn renders_and_supports_select_all_copy_and_search(cx: &mut TestAppContext) {
    cx.update(init);
    let md = "# Title\n\nHello **Markdown** world.\n\n```rust\nlet x = 42;\n```\n";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    view.update_in(cx, |v, window, cx| {
        v.select_all(&SelectAll, window, cx);
    });
    let selected = view.read_with(cx, |v, _| v.selected_text());
    assert!(
        selected
            .as_deref()
            .is_some_and(|s| s.contains("Title") && s.contains("Hello Markdown world."))
    );

    view.update_in(cx, |v, window, cx| {
        v.open_search(window, cx);
        v.set_search_query("markdown".to_string(), cx);
    });
    assert_eq!(view.read_with(cx, |v, _| v.search_match_count()), 1);

    view.update_in(cx, |v, window, cx| {
        v.close_search(Some(window), cx);
    });
    assert!(!view.read_with(cx, |v, _| v.is_search_open()));
}

#[gpui::test]
fn resolves_anchors_and_relative_file_links(cx: &mut TestAppContext) {
    let dir = std::env::temp_dir().join(format!(
        "aera_md_test_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(dir.join("docs")).expect("temp dir");
    let md_path = dir.join("docs/guide.md");
    let target_rs = dir.join("src_file.rs");
    std::fs::write(&md_path, "# Section\n").expect("write md");
    std::fs::write(&target_rs, "fn ok() {}\n").expect("write rs");

    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            md_path.clone(),
            "docs/guide.md".to_string(),
            Some(dir.clone()),
            "# Section\n".to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    let anchor = view.read_with(cx, |v, _| v.resolve_link("#section"));
    assert_eq!(anchor, ResolvedLink::Anchor("section".to_string()));

    let local = view.read_with(cx, |v, _| v.resolve_link("../src_file.rs:12"));
    assert_eq!(
        local,
        ResolvedLink::LocalFile {
            path: normalize_path(&target_rs),
            line: Some(12),
        }
    );

    let ext = view.read_with(cx, |v, _| v.resolve_link("https://example.com"));
    assert_eq!(
        ext,
        ResolvedLink::External("https://example.com".to_string())
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn keyboard_search_navigation_and_escape_hierarchy(cx: &mut TestAppContext) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    cx.update(init);
    let md = "# Heading\n\nFirst alpha token and second alpha token.\n";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    let close_count = Arc::new(AtomicUsize::new(0));
    let close_counter = close_count.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &MarkdownPreviewEvent, _| {
            if matches!(ev, MarkdownPreviewEvent::CloseRequested) {
                close_counter.fetch_add(1, Ordering::SeqCst);
            }
        })
    });

    cx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    // Open search via Cmd+F / Ctrl+F, type query, cycle matches with Cmd+G / Ctrl+G.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-f a l p h a"));
    assert!(view.read_with(cx, |v, _| v.is_search_open()));
    assert_eq!(view.read_with(cx, |v, _| v.search_match_count()), 2);
    assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(0));

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-g"));
    assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(1));

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-g"));
    assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(0));

    #[cfg(not(target_os = "macos"))]
    {
        cx.simulate_keystrokes("f3");
        assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(1));
        cx.simulate_keystrokes("shift-f3");
        assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(0));
    }

    // Select all while search is open, then verify Esc layers:
    // 1st Esc closes search, 2nd Esc clears selection, 3rd Esc emits CloseRequested.
    view.update_in(cx, |v, window, cx| {
        v.select_all(&SelectAll, window, cx);
    });
    assert!(view.read_with(cx, |v, _| v.selected_text().is_some()));

    cx.simulate_keystrokes("escape");
    assert!(!view.read_with(cx, |v, _| v.is_search_open()));
    assert!(view.read_with(cx, |v, _| v.selected_text().is_some()));
    assert_eq!(close_count.load(Ordering::SeqCst), 0);

    cx.simulate_keystrokes("escape");
    assert!(view.read_with(cx, |v, _| v.selected_text().is_none()));
    assert_eq!(close_count.load(Ordering::SeqCst), 0);

    cx.simulate_keystrokes("escape");
    assert_eq!(close_count.load(Ordering::SeqCst), 1);
}

fn minimal_rgba_png(width: u32, height: u32) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFF_u32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }
    fn adler32(data: &[u8]) -> u32 {
        let mut a = 1u32;
        let mut b = 0u32;
        for &byte in data {
            a = (a + u32::from(byte)) % 65521;
            b = (b + a) % 65521;
        }
        (b << 16) | a
    }
    fn push_chunk(out: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) {
        let len = u32::try_from(data.len()).expect("chunk length fits u32");
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(&kind);
        out.extend_from_slice(data);
        let mut crc_buf = Vec::with_capacity(4 + data.len());
        crc_buf.extend_from_slice(&kind);
        crc_buf.extend_from_slice(data);
        out.extend_from_slice(&crc32(&crc_buf).to_be_bytes());
    }

    let mut raw = Vec::with_capacity((width as usize * 4 + 1) * height as usize);
    for _ in 0..height {
        raw.push(0); // filter type 0
        raw.extend(std::iter::repeat_n([40u8, 120, 200, 255], width as usize).flatten());
    }

    let mut zlib = vec![0x78, 0x01];
    let mut offset = 0usize;
    while offset < raw.len() {
        let end = (offset + 65535).min(raw.len());
        let is_last = u8::from(end == raw.len());
        let len = u16::try_from(end - offset).expect("deflate block <= 65535");
        zlib.push(is_last);
        zlib.extend_from_slice(&len.to_le_bytes());
        zlib.extend_from_slice(&(!len).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..end]);
        offset = end;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut png = Vec::from(*b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    push_chunk(&mut png, *b"IHDR", &ihdr);
    push_chunk(&mut png, *b"IDAT", &zlib);
    push_chunk(&mut png, *b"IEND", &[]);
    png
}

#[gpui::test]
fn loads_remote_and_local_images_and_renders_fallback(cx: &mut TestAppContext) {
    use gpui::http_client::{AsyncBody, FakeHttpClient, Response};

    let png_bytes = minimal_rgba_png(1200, 600);
    let dir = std::env::temp_dir().join(format!(
        "aera_md_img_test_{}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    let local_png = dir.join("local.png");
    std::fs::write(&local_png, &png_bytes).expect("write local png");

    let fake_http = FakeHttpClient::create({
        let png_bytes = png_bytes.clone();
        move |req| {
            let uri = req.uri().to_string();
            let bytes = png_bytes.clone();
            async move {
                if uri.ends_with("/ok.png") {
                    Ok(Response::builder()
                        .status(200)
                        .header("Content-Type", "image/png")
                        .body(AsyncBody::from_bytes(bytes.into()))
                        .expect("200 response"))
                } else {
                    Ok(Response::builder()
                        .status(404)
                        .body(AsyncBody::empty())
                        .expect("404 response"))
                }
            }
        }
    });
    cx.update(|cx| {
        cx.set_http_client(fake_http);
    });

    let small_png = dir.join("small.png");
    std::fs::write(&small_png, minimal_rgba_png(64, 32)).expect("write small png");

    let md = "![remote ok](https://example.com/ok.png)\n\n![local](local.png)\n\n![small image with longer caption text](small.png)\n\n![broken](https://example.com/missing.png)\n";
    let (_view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            dir.join("README.md"),
            "README.md".to_string(),
            Some(dir.clone()),
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let remote_bounds = cx.debug_bounds("md-img-0-0").expect("remote img bounds");
    let local_bounds = cx.debug_bounds("md-img-1-0").expect("local img bounds");
    let small_bounds = cx.debug_bounds("md-img-2-0").expect("small img bounds");
    let broken_bounds = cx
        .debug_bounds("md-img-3-0")
        .expect("broken img fallback bounds");
    assert!(f32::from(remote_bounds.size.width) > 100.0);
    assert!(f32::from(remote_bounds.size.height) > 50.0);
    assert!(f32::from(local_bounds.size.width) > 100.0);
    assert!((f32::from(small_bounds.size.width) - 64.0).abs() < 1.0);
    assert!((f32::from(small_bounds.size.height) - 32.0).abs() < 1.0);
    assert!(f32::from(broken_bounds.size.height) > 10.0);
    let ratio = f32::from(remote_bounds.size.width) / f32::from(remote_bounds.size.height);
    assert!(
        (ratio - 2.0).abs() < 0.05,
        "expected 2:1 aspect ratio, got {ratio} ({remote_bounds:?})"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[gpui::test]
fn plain_blocks_stay_aligned_with_rendered_text_blocks_across_images_and_blocks(
    cx: &mut TestAppContext,
) {
    cx.update(init);
    let md = "\
---
title: test
---

# Main Title

Intro paragraph with `inline` code.

![first image](https://example.com/one.png)

---

## Features

* **Alpha**: First item
  * Nested item
* **Beta**: Second item

> Quoted paragraph

![second image](https://example.com/two.png)

| Col A | Col B |
| --- | --- |
| Cell 1 | Cell 2 |

```rust
let n = 1;
```

Footnote ref[^1].

[^1]: Footnote body text.
";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    view.read_with(cx, |v, _| {
        let blocks = v.text_blocks.borrow();
        assert!(!blocks.is_empty());
        for rec in blocks.iter() {
            assert_eq!(
                v.plain_block_text(rec.block_id),
                Some(rec.plain.as_ref()),
                "block_id {} drifted: rendered {:?} vs plain_blocks {:?}",
                rec.block_id,
                rec.plain,
                v.plain_block_text(rec.block_id),
            );
        }
    });
}

#[gpui::test]
fn double_click_triple_click_and_drag_selection_after_images(cx: &mut TestAppContext) {
    cx.update(init);
    let md = "\
# aera

Intro paragraph.

![aera workspace](https://example.com/workspace.png)

## Features

* **Project Files**: Powered by `aera-multibuffer`.
* **Git History Graph**: Topological commit graph.
* **Integrated Terminal**: Built-in PTY terminal.
";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.run_until_parked_with_frame();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (git_pt, history_pt, graph_pt, multibuffer_pt, term_pt) = view.read_with(cx, |v, _| {
        let blocks = v.text_blocks.borrow();
        let pt_for = |needle: &str| {
            let rec = blocks
                .iter()
                .find(|b| b.plain.contains(needle))
                .unwrap_or_else(|| panic!("missing block containing {needle:?}"));
            let byte_idx = rec.plain.find(needle).expect("needle byte index");
            let pos = rec
                .layout
                .position_for_index(byte_idx)
                .expect("position_for_index");
            let lh = rec.layout.line_height();
            gpui::point(pos.x + px(4.0), pos.y + lh * 0.5)
        };
        (
            pt_for("Git"),
            pt_for("History"),
            pt_for("Graph"),
            pt_for("multibuffer"),
            pt_for("Terminal"),
        )
    });

    // 1. Double-click "Git" after the image: must select "Git", never "Git Histor".
    cx.simulate_event(gpui::MouseDownEvent {
        position: git_pt,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(git_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    assert_eq!(
        view.read_with(cx, |v, _| v.selected_text()),
        Some("Git".to_string())
    );

    // 2. Double-click "History" and drag to "Graph".
    cx.simulate_event(gpui::MouseDownEvent {
        position: history_pt,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.selected_text()),
        Some("History".to_string())
    );
    cx.simulate_mouse_move(
        graph_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        graph_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.selected_text()),
        Some("History Graph".to_string())
    );

    // 3. Double-click inside inline code (`aera-multibuffer`).
    cx.simulate_event(gpui::MouseDownEvent {
        position: multibuffer_pt,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(
        multibuffer_pt,
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    assert_eq!(
        view.read_with(cx, |v, _| v.selected_text()),
        Some("multibuffer".to_string())
    );

    // 4. Triple-click selects the entire block.
    cx.simulate_event(gpui::MouseDownEvent {
        position: git_pt,
        modifiers: gpui::Modifiers::default(),
        button: gpui::MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    cx.simulate_mouse_up(git_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    assert_eq!(
        view.read_with(cx, |v, _| v.selected_text()),
        Some("Git History Graph: Topological commit graph.".to_string())
    );

    // 5. Single-click + drag across two list items after the image.
    cx.simulate_mouse_down(git_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_move(term_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    cx.simulate_mouse_up(term_pt, gpui::MouseButton::Left, gpui::Modifiers::default());
    let dragged = view
        .read_with(cx, |v, _| v.selected_text())
        .unwrap_or_default();
    assert!(
        dragged.starts_with("Git History Graph:") && dragged.contains('\n'),
        "expected cross-block drag selection starting at Git, got {dragged:?}"
    );
}

#[gpui::test]
fn caches_code_block_highlights_across_redraws_and_invalidates_on_theme_or_content(
    cx: &mut TestAppContext,
) {
    cx.update(init);
    let md = "# Doc\n\n```rust\npub fn answer() -> usize { 42 }\n```\n";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/CODE_CACHE.md"),
            "CODE_CACHE.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let first_highlights = view.read_with(cx, |v, _| {
        let cache = v.code_cache.borrow();
        assert_eq!(cache.len(), 1);
        let entry = cache.get(&1).expect("code block at block_id 1");
        assert_eq!(entry.lang_label.as_ref(), "rust");
        assert!(!entry.highlights.is_empty());
        Rc::clone(&entry.highlights)
    });

    // Mouse move / re-render reuses the exact cached Rc highlights allocation.
    cx.simulate_mouse_move(
        point(px(40.0), px(40.0)),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    view.read_with(cx, |v, _| {
        let cache = v.code_cache.borrow();
        let entry = cache.get(&1).expect("cached block");
        assert!(Rc::ptr_eq(&first_highlights, &entry.highlights));
    });

    // Theme change invalidates cache immediately and repopulates on next draw.
    let alt_theme = MarkdownPreviewTheme {
        syn_keyword: gpui::rgb(0xff3366),
        ..Default::default()
    };
    view.update(cx, |v, cx| {
        v.set_theme(Arc::new(alt_theme), cx);
        assert!(v.code_cache.borrow().is_empty());
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        let cache = v.code_cache.borrow();
        let entry = cache.get(&1).expect("repopulated after theme change");
        assert!(!Rc::ptr_eq(&first_highlights, &entry.highlights));
        assert!(
            entry
                .highlights
                .iter()
                .any(|(_, style)| style.color == Some(gpui::Hsla::from(gpui::rgb(0xff3366))))
        );
    });

    // Content change invalidates cache immediately and updates rendered code.
    view.update(cx, |v, cx| {
        v.set_content(
            "```python\ndef hello():\n    return 1\n```\n".to_string(),
            cx,
        );
        assert!(v.code_cache.borrow().is_empty());
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        let cache = v.code_cache.borrow();
        let entry = cache.get(&0).expect("repopulated after content change");
        assert_eq!(entry.lang_label.as_ref(), "python");
    });
}

#[gpui::test]
fn mermaid_diagram_renders_toggles_zooms_and_prunes_cache(cx: &mut TestAppContext) {
    cx.update(init);
    let md = "# Flow\n\n```mermaid 120\nflowchart LR\n  A[Start] --> B[Finish]\n```\n";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/MERMAID.md"),
            "MERMAID.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let bounds = cx
        .debug_bounds("md-mermaid-1")
        .expect("mermaid diagram bounds");
    assert!(f32::from(bounds.size.width) > 40.0);
    assert!(f32::from(bounds.size.height) > 20.0);

    let key = view.read_with(cx, |v, _| {
        let key = aera_mermaid::MermaidDiagramKey::new(
            "flowchart LR\n  A[Start] --> B[Finish]",
            120,
            v.mermaid_theme_fingerprint,
        );
        let entry = v
            .mermaid_cache
            .get(&key)
            .expect("cached mermaid diagram entry");
        assert!(matches!(
            entry.status(),
            aera_mermaid::MermaidRenderStatus::Ready { .. }
        ));
        key
    });

    // Trackpad pinch zooms smoothly off 1.0 and debounces crisp rerasterization.
    cx.simulate_event(gpui::PinchEvent {
        position: bounds.center(),
        delta: 0.02,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.simulate_event(gpui::PinchEvent {
        position: bounds.center(),
        delta: 0.25,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    gpui::TestBackgroundExecutorExt::advance_clock(
        &cx.executor(),
        std::time::Duration::from_millis(200),
    );
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    view.read_with(cx, |v, _| {
        let state = v.mermaid_states.get(&1).expect("state");
        assert!(!state.showing_code);
        assert!(
            state.zoom > 1.25,
            "expected trackpad pinch to zoom > 1.25, got {}",
            state.zoom
        );
        let entry = v.mermaid_cache.get(&key).expect("rerasterized entry");
        assert!(matches!(
            entry.status(),
            aera_mermaid::MermaidRenderStatus::Ready {
                rasterized_scale,
                ..
            } if (rasterized_scale - state.zoom).abs() < 0.02
        ));
    });

    // Toggle to Code mode -> shows syntax-highlighted source instead of diagram viewport.
    view.update(cx, |v, cx| {
        v.mermaid_states.entry(1).or_default().showing_code = true;
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(cx.debug_bounds("md-mermaid-1").is_none());
    view.read_with(cx, |v, _| {
        assert!(v.code_cache.borrow().contains_key(&1));
    });

    // Unclosed mermaid fence must NOT spawn merman rendering.
    view.update(cx, |v, cx| {
        v.set_content("```mermaid\nflowchart TD\n  A --> B".to_string(), cx);
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(v.mermaid_cache.is_empty());
        assert!(v.code_cache.borrow().contains_key(&0));
    });
}

#[gpui::test]
fn mermaid_wide_diagram_scrolls_horizontally_and_narrow_centers(cx: &mut TestAppContext) {
    cx.update(init);
    let md = "\
```mermaid
flowchart LR
  A[Start] --> B[End]
```

```mermaid
flowchart LR
  N1[Ingestion Gateway] --> N2[Tokenizer] --> N3[Parser] --> N4[Planner] --> N5[Scheduler] --> N6[Executor] --> N7[Cache] --> N8[Renderer] --> N9[Compositor] --> N10[Display]
```
";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/MERMAID_SCROLL.md"),
            "MERMAID_SCROLL.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    // Block 0 is narrow, block 1 is wide.
    let (narrow_max_x, wide_max_x, wide_off_x) = view.read_with(cx, |v, _| {
        let narrow = &v
            .mermaid_states
            .get(&0)
            .expect("narrow state")
            .scroll_handle;
        let wide = &v.mermaid_states.get(&1).expect("wide state").scroll_handle;
        (
            f32::from(narrow.max_offset().x),
            f32::from(wide.max_offset().x),
            f32::from(wide.offset().x),
        )
    });
    assert!(
        narrow_max_x <= 0.5,
        "narrow diagram must fit cleanly (max_offset.x={narrow_max_x})"
    );
    assert!(
        wide_max_x > 50.0,
        "wide diagram must overflow horizontally (max_offset.x={wide_max_x})"
    );
    assert!(
        wide_off_x.abs() < 1.0,
        "wide diagram must start at left edge (offset.x={wide_off_x})"
    );

    let narrow_vp = cx.debug_bounds("md-mermaid-0").expect("narrow vp");
    let narrow_img = cx.debug_bounds("md-mermaid-img-0").expect("narrow img");
    let left_gap = f32::from(narrow_img.left() - narrow_vp.left());
    let right_gap = f32::from(narrow_vp.right() - narrow_img.right());
    assert!(
        left_gap >= 0.0 && right_gap >= 0.0 && (left_gap - right_gap).abs() < 4.0,
        "narrow diagram must center horizontally (left_gap={left_gap}, right_gap={right_gap})"
    );

    let wide_vp = cx.debug_bounds("md-mermaid-1").expect("wide vp");
    let wide_img = cx.debug_bounds("md-mermaid-img-1").expect("wide img");
    assert!(
        wide_img.left() >= wide_vp.left(),
        "wide diagram left edge must not clip negative: vp={wide_vp:?}, img={wide_img:?}"
    );
    assert!(
        wide_img.right() > wide_vp.right(),
        "wide diagram must extend past right viewport edge: vp={wide_vp:?}, img={wide_img:?}"
    );

    // Horizontal wheel event scrolls the wide diagram.
    cx.simulate_event(gpui::ScrollEvent {
        position: wide_vp.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(px(-80.0), px(0.0))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let wide_off_after = view.read_with(cx, |v, _| {
        f32::from(
            v.mermaid_states
                .get(&1)
                .expect("wide state")
                .scroll_handle
                .offset()
                .x,
        )
    });
    assert!(
        wide_off_after < -40.0,
        "horizontal wheel event must scroll wide diagram, got {wide_off_after}"
    );
}

#[gpui::test]
fn mermaid_cursor_anchored_zoom_tracks_mouse_x_and_y(cx: &mut TestAppContext) {
    use std::fmt::Write as _;

    cx.update(init);
    let mut pad = String::new();
    for i in 0..35 {
        let _ = writeln!(pad, "Context line {i} for vertical scroll headroom.\n");
    }
    let diagram = "flowchart LR\n  A[Alpha] --> B[Beta] --> C[Gamma] --> D[Delta]\n  B --> E[Epsilon]\n  C --> F[Zeta]\n  E --> G[Eta]";
    let md = format!("{pad}\n```mermaid\n{diagram}\n```\n\n{pad}");

    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/MERMAID_ANCHOR.md"),
            "MERMAID_ANCHOR.md".to_string(),
            None,
            md,
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let block_id = view.read_with(cx, |v, _| {
        *v.mermaid_states.keys().next().expect("mermaid block id")
    });
    // Scroll outer markdown view down enough that the diagram sits comfortably in viewport.
    view.update(cx, |v, cx| {
        let vp_top = f32::from(v.scroll_handle.bounds().top());
        let target_top = f32::from(
            v.mermaid_states
                .get(&block_id)
                .expect("state")
                .scroll_handle
                .bounds()
                .top(),
        );
        let shift = (target_top - vp_top - 80.0).max(0.0);
        v.scroll_handle.set_offset(point(px(0.0), px(-shift)));
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let img_sel: &'static str = Box::leak(format!("md-mermaid-img-{block_id}").into_boxed_str());
    let vp_sel: &'static str = Box::leak(format!("md-mermaid-{block_id}").into_boxed_str());

    let (max_x_init, off_x_init) = view.read_with(cx, |v, _| {
        let h = &v
            .mermaid_states
            .get(&block_id)
            .expect("state")
            .scroll_handle;
        (f32::from(h.max_offset().x), f32::from(h.offset().x))
    });
    assert!(max_x_init <= 0.5, "diagram must fit initially");
    assert!(off_x_init.abs() < 0.5);

    // 1. Pinch zoom IN on the right-bottom side of the centered diagram.
    let img_b0 = cx.debug_bounds(img_sel).expect("img bounds 0");
    let right_anchor = point(img_b0.right() - px(14.0), img_b0.bottom() - px(12.0));
    for _ in 0..4 {
        cx.simulate_event(gpui::PinchEvent {
            position: right_anchor,
            delta: 0.30,
            modifiers: gpui::Modifiers::default(),
            phase: gpui::TouchPhase::Moved,
        });
    }
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let (max_x_right, off_x_right) = view.read_with(cx, |v, _| {
        let h = &v
            .mermaid_states
            .get(&block_id)
            .expect("state")
            .scroll_handle;
        (f32::from(h.max_offset().x), f32::from(h.offset().x))
    });
    assert!(max_x_right > 40.0);
    assert!(
        off_x_right < -25.0,
        "zooming right side of centered diagram must scroll rightward, got {off_x_right}"
    );

    // 2. While overflowing, zoom in and back out from an interior point; BOTH X and Y under
    // cursor must stay pinned.
    let img_b1 = cx.debug_bounds(img_sel).expect("img bounds 1");
    let vp_b1 = cx.debug_bounds(vp_sel).expect("vp bounds 1");
    let interior_anchor = point(
        vp_b1.left() + vp_b1.size.width * 0.65,
        img_b1.top() + img_b1.size.height * 0.75,
    );
    let norm_x = f32::from(interior_anchor.x - img_b1.left()) / f32::from(img_b1.size.width);
    let norm_y = f32::from(interior_anchor.y - img_b1.top()) / f32::from(img_b1.size.height);

    cx.simulate_event(gpui::PinchEvent {
        position: interior_anchor,
        delta: 0.25,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let img_b2 = cx.debug_bounds(img_sel).expect("img bounds 2");
    let tracked_x = img_b2.left() + img_b2.size.width * norm_x;
    let tracked_y = img_b2.top() + img_b2.size.height * norm_y;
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

    cx.simulate_event(gpui::PinchEvent {
        position: interior_anchor,
        delta: -0.20,
        modifiers: gpui::Modifiers::default(),
        phase: gpui::TouchPhase::Moved,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let img_b3 = cx.debug_bounds(img_sel).expect("img bounds 3");
    let tracked_x_out = img_b3.left() + img_b3.size.width * norm_x;
    let tracked_y_out = img_b3.top() + img_b3.size.height * norm_y;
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

#[test]
fn horizontal_scroll_filter_locks_axis_and_handles_jitter_and_ended() {
    use super::mermaid::HorizontalScrollFilter;

    let make_precise = |dx: f32, dy: f32, phase| gpui::ScrollEvent {
        position: point(px(10.0), px(10.0)),
        delta: gpui::ScrollDelta::Pixels(point(px(dx), px(dy))),
        modifiers: gpui::Modifiers::default(),
        touch_phase: phase,
        source: gpui::ScrollSource::Pointer,
    };

    let mut filter = HorizontalScrollFilter::default();
    let lh = px(20.0);

    // 1. Horizontal gesture locks horizontal and swallows vertical jitter + Ended tail.
    assert!(
        !filter.should_stop_propagation(&make_precise(0.0, 0.0, gpui::TouchPhase::Started), lh)
    );
    assert!(
        filter.should_stop_propagation(&make_precise(-60.0, -4.0, gpui::TouchPhase::Moved), lh)
    );
    assert!(filter.should_stop_propagation(&make_precise(0.0, -2.0, gpui::TouchPhase::Moved), lh));
    assert!(filter.should_stop_propagation(&make_precise(0.0, 0.0, gpui::TouchPhase::Moved), lh));
    assert!(filter.should_stop_propagation(&make_precise(0.0, -1.0, gpui::TouchPhase::Ended), lh));

    // 2. Vertical gesture locks vertical and never flips to horizontal on horizontal jitter.
    assert!(
        !filter.should_stop_propagation(&make_precise(0.0, 0.0, gpui::TouchPhase::Started), lh)
    );
    assert!(
        !filter.should_stop_propagation(&make_precise(1.0, -60.0, gpui::TouchPhase::Moved), lh)
    );
    assert!(!filter.should_stop_propagation(&make_precise(-2.0, 0.0, gpui::TouchPhase::Moved), lh));
    assert!(!filter.should_stop_propagation(&make_precise(0.0, -4.0, gpui::TouchPhase::Ended), lh));

    // 3. Non-precise mouse wheel uses dominant axis.
    let horiz_lines = gpui::ScrollEvent {
        position: point(px(10.0), px(10.0)),
        delta: gpui::ScrollDelta::Lines(point(-3.0, -0.2)),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    };
    assert!(filter.should_stop_propagation(&horiz_lines, lh));

    let vert_lines = gpui::ScrollEvent {
        position: point(px(10.0), px(10.0)),
        delta: gpui::ScrollDelta::Lines(point(0.2, -3.0)),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    };
    assert!(!filter.should_stop_propagation(&vert_lines, lh));
}

#[gpui::test]
fn mermaid_horizontal_scroll_does_not_scroll_preview_vertically(cx: &mut TestAppContext) {
    use std::fmt::Write as _;

    cx.update(init);
    let mut pad = String::new();
    for i in 0..35 {
        let _ = writeln!(pad, "Context line {i} for vertical scroll headroom.\n");
    }
    let md = format!(
        "{pad}\n```mermaid\nflowchart LR\n  N1[Ingestion Gateway] --> N2[Tokenizer] --> N3[Parser] --> N4[Planner] --> N5[Scheduler] --> N6[Executor] --> N7[Cache] --> N8[Renderer] --> N9[Compositor] --> N10[Display]\n```\n\n```mermaid\nflowchart LR\n  A[Start] --> B[End]\n```\n\n{pad}"
    );

    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/MERMAID_ISOLATED_SCROLL.md"),
            "MERMAID_ISOLATED_SCROLL.md".to_string(),
            None,
            md,
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let mut block_ids: Vec<usize> =
        view.read_with(cx, |v, _| v.mermaid_states.keys().copied().collect());
    block_ids.sort_unstable();
    assert_eq!(block_ids.len(), 2, "expected 2 mermaid blocks");
    let wide_id = block_ids[0];
    let narrow_id = block_ids[1];

    // Position the wide diagram comfortably inside the viewport with vertical headroom above & below.
    view.update(cx, |v, cx| {
        let vp_top = f32::from(v.scroll_handle.bounds().top());
        let wide_top = f32::from(
            v.mermaid_states
                .get(&wide_id)
                .expect("wide state")
                .scroll_handle
                .bounds()
                .top(),
        );
        let shift = (wide_top - vp_top - 80.0).max(0.0);
        v.scroll_handle.set_offset(point(px(0.0), px(-shift)));
        cx.notify();
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (wide_handle, narrow_handle, y_before, max_y) = view.read_with(cx, |v, _| {
        let wide = v
            .mermaid_states
            .get(&wide_id)
            .expect("wide")
            .scroll_handle
            .clone();
        let narrow = v
            .mermaid_states
            .get(&narrow_id)
            .expect("narrow")
            .scroll_handle
            .clone();
        (
            wide,
            narrow,
            f32::from(v.scroll_handle.offset().y),
            f32::from(v.scroll_handle.max_offset().y),
        )
    });
    assert!(max_y > 200.0, "expected vertical overflow, got {max_y}");
    assert!(
        y_before < -40.0 && (max_y + y_before) > 40.0,
        "expected vertical scroll headroom: y_before={y_before}, max_y={max_y}"
    );
    assert!(
        f32::from(wide_handle.max_offset().x) > 50.0,
        "wide diagram must overflow horizontally"
    );
    assert!(
        f32::from(narrow_handle.max_offset().x) <= 0.5,
        "narrow diagram must fit without horizontal overflow"
    );

    let wide_sel: &'static str = Box::leak(format!("md-mermaid-{wide_id}").into_boxed_str());
    let wide_pos = cx.debug_bounds(wide_sel).expect("wide bounds").center();

    let sim_pixels = |cx: &mut gpui::VisualTestContext, pos, dx: f32, dy: f32, phase| {
        cx.simulate_event(gpui::ScrollEvent {
            position: pos,
            delta: gpui::ScrollDelta::Pixels(point(px(dx), px(dy))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: phase,
            source: gpui::ScrollSource::Pointer,
        });
    };

    // 1. Pure horizontal wheel scroll over wide mermaid must NOT scroll preview vertically.
    sim_pixels(cx, wide_pos, -80.0, 0.0, gpui::TouchPhase::Moved);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let y_after_pure_x = view.read_with(cx, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        f32::from(wide_handle.offset().x) < -40.0,
        "wide diagram must scroll horizontally, got {:?}",
        wide_handle.offset()
    );
    assert!(
        (y_after_pure_x - y_before).abs() <= 0.01,
        "pure horizontal scroll inside mermaid must not scroll preview vertically: before={y_before}, after={y_after_pure_x}"
    );

    // 2. Diagonal horizontal swipe with mid-swipe vertical jitter + Ended tail must NOT scroll preview vertically.
    sim_pixels(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Started);
    sim_pixels(cx, wide_pos, -80.0, -6.0, gpui::TouchPhase::Moved);
    sim_pixels(cx, wide_pos, 0.0, -2.0, gpui::TouchPhase::Moved);
    sim_pixels(cx, wide_pos, -4.0, -1.0, gpui::TouchPhase::Ended);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let y_after_diag = view.read_with(cx, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        (y_after_diag - y_before).abs() <= 0.01,
        "diagonal horizontal swipe inside mermaid must not scroll preview vertically: before={y_before}, after={y_after_diag}"
    );

    // 3. Overscrolling past the horizontal edge with diagonal dy still must NOT leak to preview.
    sim_pixels(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Started);
    sim_pixels(cx, wide_pos, -2000.0, -12.0, gpui::TouchPhase::Moved);
    sim_pixels(cx, wide_pos, -200.0, -4.0, gpui::TouchPhase::Moved);
    sim_pixels(cx, wide_pos, 0.0, -1.0, gpui::TouchPhase::Ended);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let y_after_overscroll = view.read_with(cx, |v, _| f32::from(v.scroll_handle.offset().y));
    let wide_x_at_edge = f32::from(wide_handle.offset().x);
    assert!(
        (wide_x_at_edge + f32::from(wide_handle.max_offset().x)).abs() <= 1.0,
        "wide diagram should clamp at horizontal edge"
    );
    assert!(
        (y_after_overscroll - y_before).abs() <= 0.01,
        "horizontal overscroll inside mermaid must not scroll preview vertically: before={y_before}, after={y_after_overscroll}"
    );

    // 4. Non-precise horizontal wheel (Lines) also must NOT scroll preview vertically.
    cx.simulate_event(gpui::ScrollEvent {
        position: wide_pos,
        delta: gpui::ScrollDelta::Lines(point(2.0, -0.2)),
        modifiers: gpui::Modifiers::default(),
        touch_phase: gpui::TouchPhase::Moved,
        source: gpui::ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let y_after_lines = view.read_with(cx, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        (y_after_lines - y_before).abs() <= 0.01,
        "non-precise horizontal wheel inside mermaid must not scroll preview vertically: before={y_before}, after={y_after_lines}"
    );
    let wide_x_after_lines = f32::from(wide_handle.offset().x);

    // 5. Vertical scroll directly over the wide mermaid diagram still scrolls the preview vertically
    // without disturbing the diagram's horizontal scroll position.
    sim_pixels(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Started);
    sim_pixels(cx, wide_pos, 1.0, -80.0, gpui::TouchPhase::Moved);
    sim_pixels(cx, wide_pos, 0.0, 0.0, gpui::TouchPhase::Ended);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let y_after_vert = view.read_with(cx, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        (y_after_vert - y_before).abs() > 40.0,
        "vertical scroll over mermaid must still scroll preview: before={y_before}, after={y_after_vert}"
    );
    assert!(
        (f32::from(wide_handle.offset().x) - wide_x_after_lines).abs() <= 0.01,
        "vertical scroll over mermaid must preserve horizontal offset"
    );

    // 6. Diagonal horizontal swipe + Ended over the narrow (non-overflowing) mermaid diagram
    // also must NOT scroll the preview vertically.
    let narrow_sel: &'static str = Box::leak(format!("md-mermaid-{narrow_id}").into_boxed_str());
    let narrow_pos = cx.debug_bounds(narrow_sel).expect("narrow bounds").center();
    sim_pixels(cx, narrow_pos, 0.0, 0.0, gpui::TouchPhase::Started);
    sim_pixels(cx, narrow_pos, -80.0, -6.0, gpui::TouchPhase::Moved);
    sim_pixels(cx, narrow_pos, 0.0, -2.0, gpui::TouchPhase::Moved);
    sim_pixels(cx, narrow_pos, -4.0, -1.0, gpui::TouchPhase::Ended);
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let y_after_narrow = view.read_with(cx, |v, _| f32::from(v.scroll_handle.offset().y));
    assert!(
        (y_after_narrow - y_after_vert).abs() <= 0.01,
        "horizontal swipe over narrow mermaid must not scroll preview vertically: before={y_after_vert}, after={y_after_narrow}"
    );
}

#[gpui::test]
fn mermaid_copy_icon_button_copies_source_without_layout_shift(cx: &mut TestAppContext) {
    cx.update(init);
    let diagram = "flowchart LR\n  A[Alpha] --> B[Beta]";
    let md = format!("```mermaid\n{diagram}\n```\n");
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/MERMAID_COPY_ICON.md"),
            "MERMAID_COPY_ICON.md".to_string(),
            None,
            md,
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let block_id = view.read_with(cx, |v, _| {
        *v.mermaid_states.keys().next().expect("mermaid block id")
    });
    let copy_sel: &'static str = Box::leak(format!("md-copy-code-{block_id}").into_boxed_str());
    let bounds_before = cx.debug_bounds(copy_sel).expect("copy icon bounds");
    assert!(
        (f32::from(bounds_before.size.width) - f32::from(bounds_before.size.height)).abs() < 1.0,
        "copy button should be a compact square icon button, got {:?}",
        bounds_before.size
    );

    cx.simulate_click(bounds_before.center(), gpui::Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let clip = cx
        .read(|app| app.read_clipboard(gpui::ClipboardKind::Standard))
        .and_then(|item| item.text())
        .expect("clipboard text after clicking copy icon");
    assert_eq!(clip, diagram);

    let bounds_after = cx
        .debug_bounds(copy_sel)
        .expect("copy icon bounds after click");
    assert!(
        (f32::from(bounds_after.size.width) - f32::from(bounds_before.size.width)).abs() < 0.1,
        "copy icon button width must not shift when copied: before={:?}, after={:?}",
        bounds_before.size,
        bounds_after.size
    );
}

#[gpui::test]
fn inline_quote_type_over_selection_emits_event_and_manages_slots(cx: &mut TestAppContext) {
    use std::sync::Mutex;

    cx.update(init);
    let md = "# Intro\n\nAlpha target phrase beta.\n\nSecond paragraph.\n";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/docs/spec.md"),
            "docs/spec.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let cx = &mut cx;

    let events: Arc<Mutex<Vec<MarkdownPreviewEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sub = events.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &MarkdownPreviewEvent, _| {
            events_sub.lock().expect("lock").push(ev.clone());
        })
    });

    cx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    // Select "target phrase" in block 1 (first paragraph).
    let (block_id, start_off, end_off) = view.read_with(cx, |v, _| {
        let (id, text) = v
            .plain_blocks
            .iter()
            .find(|(_, t)| t.contains("target phrase"))
            .expect("paragraph block");
        let s = text.find("target phrase").expect("phrase");
        (*id, s, s + "target phrase".len())
    });
    view.update(cx, |v, cx| {
        v.selection = Some(TextSelection {
            anchor: TextPos {
                block_id,
                offset: start_off,
            },
            head: TextPos {
                block_id,
                offset: end_off,
            },
        });
        cx.notify();
    });

    // Disabled by default: typing must NOT emit InlineQuoteRequested.
    cx.simulate_keystrokes("w");
    cx.run_until_parked();
    assert!(events.lock().expect("lock").is_empty());

    // Enable inline quoting and type "w" over the selection.
    view.update(cx, |v, cx| v.set_inline_quote_enabled(true, cx));
    cx.simulate_keystrokes("w");
    cx.run_until_parked();

    let captured = events.lock().expect("lock").clone();
    assert_eq!(captured.len(), 1);
    match &captured[0] {
        MarkdownPreviewEvent::InlineQuoteRequested {
            file_path,
            start_block_id,
            start_offset,
            end_block_id,
            end_offset,
            start_lineno,
            end_lineno,
            selected_text,
            context_text,
            initial_char,
        } => {
            assert_eq!(file_path, "docs/spec.md");
            assert_eq!(*start_block_id, block_id);
            assert_eq!(*start_offset, start_off);
            assert_eq!(*end_block_id, block_id);
            assert_eq!(*end_offset, end_off);
            assert_eq!(*start_lineno, Some(3));
            assert_eq!(*end_lineno, Some(3));
            assert_eq!(selected_text, "target phrase");
            assert_eq!(context_text, "Alpha target phrase beta.");
            assert_eq!(initial_char, "w");
        }
        other => panic!("expected InlineQuoteRequested, got {other:?}"),
    }

    // Insert slot and verify lookup, highlight range, and rendering.
    let slot = MarkdownInlineQuoteSlot {
        id: 42,
        after_block_id: block_id,
        highlight: MarkdownQuoteHighlightRange {
            slot_id: 42,
            start_block_id: block_id,
            start_offset: start_off,
            end_block_id: block_id,
            end_offset: end_off,
        },
        render: Arc::new(|_, _| {
            div()
                .debug_selector(|| "test-md-iq-slot".to_string())
                .h(px(28.0))
                .child("comment")
                .into_any_element()
        }),
        on_dismiss: None,
    };
    view.update(cx, |v, cx| v.insert_inline_quote_slot(slot, cx));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    assert!(cx.debug_bounds("test-md-iq-slot").is_some());
    view.read_with(cx, |v, _| {
        assert!(!v.has_selection());
        assert_eq!(
            v.find_inline_quote_slot(block_id, start_off, block_id, end_off),
            Some(42)
        );
        assert_eq!(
            v.quote_ranges_for_block(block_id, 25),
            vec![start_off..end_off]
        );
    });

    // Editing an unrelated later block preserves the slot.
    events.lock().expect("lock").clear();
    view.update(cx, |v, cx| {
        v.set_content(
            "# Intro\n\nAlpha target phrase beta.\n\nEdited second paragraph.\n".to_string(),
            cx,
        );
    });
    assert!(events.lock().expect("lock").is_empty());
    assert_eq!(
        view.read_with(cx, |v, _| v.inline_quote_slot_ids()),
        vec![42]
    );

    // Modifying the quoted block removes the slot and emits InlineQuoteSlotsRemoved.
    view.update(cx, |v, cx| {
        v.set_content("# Intro\n\nCompletely rewritten.\n".to_string(), cx);
    });
    assert_eq!(
        view.read_with(cx, |v, _| v.inline_quote_slot_ids()),
        Vec::<u64>::new()
    );
    assert_eq!(
        *events.lock().expect("lock"),
        vec![MarkdownPreviewEvent::InlineQuoteSlotsRemoved(vec![42])]
    );
}

#[gpui::test]
fn inline_quote_code_block_lines_and_context_menu_escape(cx: &mut TestAppContext) {
    use std::sync::Mutex;

    cx.update(init);
    let md = "# Code\n\n```rust\nfn one() {}\nfn two() {}\nfn three() {}\n```\n";
    let (view, mut cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/CODE.md"),
            "CODE.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
        .with_inline_quote_enabled(true)
    });
    let cx = &mut cx;

    let events: Arc<Mutex<Vec<MarkdownPreviewEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_sub = events.clone();
    let _sub = cx.update(|_, cx| {
        cx.subscribe(&view, move |_, ev: &MarkdownPreviewEvent, _| {
            events_sub.lock().expect("lock").push(ev.clone());
        })
    });

    cx.update(|window, cx| {
        let focus = view.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        window.draw(cx).clear(cx);
    });

    let (code_block_id, start_off, end_off) = view.read_with(cx, |v, _| {
        let (id, text) = v
            .plain_blocks
            .iter()
            .find(|(_, t)| t.contains("fn two()"))
            .expect("code block");
        let s = text.find("two").expect("two");
        (*id, s, s + "two".len())
    });

    view.update(cx, |v, cx| {
        v.selection = Some(TextSelection {
            anchor: TextPos {
                block_id: code_block_id,
                offset: start_off,
            },
            head: TextPos {
                block_id: code_block_id,
                offset: end_off,
            },
        });
        v.context_menu = Some(point(px(40.0), px(40.0)));
        cx.notify();
    });

    // Escape closes context menu first without clearing selection or closing preview.
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    view.read_with(cx, |v, _| {
        assert!(!v.has_context_menu());
        assert!(v.has_selection());
    });
    assert!(events.lock().expect("lock").is_empty());

    // Triggering quote from code block reports exact fenced code line number (line 5).
    let emitted = view.update(cx, |v, cx| v.request_inline_quote_from_selection("", cx));
    assert!(emitted);
    let captured = events.lock().expect("lock").clone();
    assert_eq!(captured.len(), 1);
    match &captured[0] {
        MarkdownPreviewEvent::InlineQuoteRequested {
            start_lineno,
            end_lineno,
            selected_text,
            context_text,
            initial_char,
            ..
        } => {
            assert_eq!(*start_lineno, Some(5));
            assert_eq!(*end_lineno, Some(5));
            assert_eq!(selected_text, "two");
            assert_eq!(context_text, "fn two() {}");
            assert_eq!(initial_char, "");
        }
        other => panic!("expected InlineQuoteRequested, got {other:?}"),
    }

    // Search bar uses TextInput: full cursor nav, selection, word/line ops, and undo.
    view.update_in(cx, |v, window, cx| {
        v.open_search(window, cx);
        v.set_search_query("alpha beta gamma".to_string(), cx);
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("alt-backspace"));
    assert_eq!(
        view.read_with(cx, |v, _| v.search_query().to_string()),
        "alpha beta "
    );

    #[cfg(target_os = "macos")]
    {
        cx.simulate_keystrokes("cmd-left right shift-right cmd-x");
        assert_eq!(
            view.read_with(cx, |v, _| v.search_query().to_string()),
            "apha beta "
        );
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(
            view.read_with(cx, |v, _| v.search_query().to_string()),
            "alpha beta "
        );
        cx.simulate_keystrokes("cmd-left ctrl-f ctrl-k");
        assert_eq!(view.read_with(cx, |v, _| v.search_query().to_string()), "a");
        cx.simulate_keystrokes("ctrl-e cmd-backspace");
        assert_eq!(view.read_with(cx, |v, _| v.search_query().to_string()), "");
    }
}

const TINY_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

#[gpui::test]
fn shared_image_cache_prefetches_serves_cached_immediately_and_revalidates_in_background(
    cx: &mut TestAppContext,
) {
    use std::sync::Mutex;

    use gpui::http_client::{AsyncBody, FakeHttpClient, Response};

    cx.update(init);

    let cache_dir = std::env::temp_dir().join(format!(
        "aera_md_shared_img_cache_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&cache_dir);

    let png_v1 = minimal_rgba_png(1600, 900);
    let png_v2 = minimal_rgba_png(800, 450);
    let (v2_gate_tx, v2_gate_rx) = futures::channel::oneshot::channel::<()>();
    let v2_gate_rx = Arc::new(Mutex::new(Some(v2_gate_rx)));
    let seen_inm: Arc<Mutex<Vec<Option<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_for_client = seen_inm.clone();
    cx.update(|cx| {
        crate::set_image_disk_cache_dir(Some(cache_dir.clone()), cx);
        cx.set_http_client(FakeHttpClient::create(move |req| {
            let inm = req
                .headers()
                .get("if-none-match")
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string);
            let call = {
                let mut guard = seen_for_client.lock().expect("lock");
                guard.push(inm);
                guard.len()
            };
            let v1 = png_v1.clone();
            let v2 = png_v2.clone();
            let v2_rx = if call >= 4 {
                v2_gate_rx.lock().expect("lock").take()
            } else {
                None
            };
            async move {
                match call {
                    // 1. Initial download (even with long max-age, future opens still revalidate).
                    1 => Ok(Response::builder()
                        .status(200)
                        .header("content-type", "image/png")
                        .header("cache-control", "public, max-age=31536000")
                        .header("etag", "\"v1\"")
                        .body(AsyncBody::from_bytes(v1.into()))
                        .expect("v1 response")),
                    // 2. Second view opens: RAM hit immediately + background 304 Not Modified.
                    2 => Ok(Response::builder()
                        .status(304)
                        .header("etag", "\"v1\"")
                        .body(AsyncBody::empty())
                        .expect("304 response")),
                    // 3. Restart (disk hit immediately) + server ignores ETag and returns same bytes:
                    //    SHA-256 matches so RenderImage is NOT replaced.
                    3 => Ok(Response::builder()
                        .status(200)
                        .header("content-type", "image/png")
                        .header("etag", "\"v1\"")
                        .body(AsyncBody::from_bytes(v1.into()))
                        .expect("same-bytes 200 response")),
                    // 4. Remote content at the same URL changes: hold on gate so we can verify
                    //    cached v1 renders immediately while v2 is still downloading.
                    _ => {
                        if let Some(rx) = v2_rx {
                            let _ = rx.await;
                        }
                        Ok(Response::builder()
                            .status(200)
                            .header("content-type", "image/png")
                            .header("etag", "\"v2\"")
                            .body(AsyncBody::from_bytes(v2.into()))
                            .expect("v2 response"))
                    }
                }
            }
        }));
    });

    let url = "https://cdn.example.test/hero.png";
    let md = format!("# Demo\n\n![hero]({url})\n");
    let source = MarkdownImageSource::Remote(SharedUri::from(url.to_string()));

    // 1. Constructing MarkdownPreviewView prefetches the image before any draw().
    let (view1, mut vcx1) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.clone(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let vcx1 = &mut vcx1;
    vcx1.run_until_parked();
    let cache_entity = view1.read_with(vcx1, |v, _| v.image_cache.clone());
    assert_eq!(
        cache_entity.read_with(vcx1, |c, _| c.loaded_dimensions_for_test(&source)),
        Some((1600, 900)),
        "images must decode at full native resolution without downscaling"
    );
    let v1_image_id = cache_entity
        .read_with(vcx1, |c, _| c.loaded_image_id_for_test(&source))
        .expect("v1 image id");

    // 2. Opening a second view immediately has the cached image in RAM and revalidates in background (304).
    let (_view2, mut vcx2) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.clone(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let vcx2 = &mut vcx2;
    assert!(
        cache_entity.read_with(vcx2, |c, _| c.has_loaded_for_test(&source)),
        "second view should immediately display the cached RAM image before revalidation finishes"
    );
    vcx2.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    vcx2.run_until_parked();
    assert_eq!(
        cache_entity.read_with(vcx2, |c, _| c.loaded_image_id_for_test(&source)),
        Some(v1_image_id),
        "304 revalidation must keep the existing RenderImage untouched"
    );

    // 3. Clearing RAM cache simulates an app restart: disk cache loads immediately,
    //    then background 200 with identical bytes skips re-decode/replacement via SHA-256.
    cache_entity.update(vcx2, |cache, cx| {
        cache.clear_for_test(cx);
    });
    let (_view3, mut vcx3) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.clone(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let vcx3 = &mut vcx3;
    vcx3.run_until_parked();
    assert_eq!(
        cache_entity.read_with(vcx3, |c, _| c.loaded_dimensions_for_test(&source)),
        Some((1600, 900))
    );
    let disk_image_id = cache_entity
        .read_with(vcx3, |c, _| c.loaded_image_id_for_test(&source))
        .expect("disk image id");

    // 4. Opening again when the server has updated the image at the same URL swaps in v2 in the background.
    let (_view4, mut vcx4) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md,
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let vcx4 = &mut vcx4;
    // Cached v1 is immediately available and drawable while v2 is still in flight.
    assert_eq!(
        cache_entity.read_with(vcx4, |c, _| c.loaded_image_id_for_test(&source)),
        Some(disk_image_id)
    );
    vcx4.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert_eq!(
        cache_entity.read_with(vcx4, |c, _| c.loaded_dimensions_for_test(&source)),
        Some((1600, 900))
    );

    // Release the background response: v2 replaces the cached image and notifies the view.
    v2_gate_tx.send(()).expect("release v2 response");
    vcx4.run_until_parked();
    assert_eq!(
        cache_entity.read_with(vcx4, |c, _| c.loaded_dimensions_for_test(&source)),
        Some((800, 450)),
        "updated bytes at the same URL must replace the cached image"
    );
    assert_ne!(
        cache_entity.read_with(vcx4, |c, _| c.loaded_image_id_for_test(&source)),
        Some(disk_image_id)
    );

    let recorded = seen_inm.lock().expect("lock").clone();
    assert_eq!(
        recorded,
        vec![
            None,
            Some("\"v1\"".to_string()),
            Some("\"v1\"".to_string()),
            Some("\"v1\"".to_string()),
        ]
    );

    let _ = std::fs::remove_dir_all(&cache_dir);
}

#[gpui::test]
fn data_uri_images_decode_and_cache(cx: &mut TestAppContext) {
    cx.update(init);
    let data_uri = format!("data:image/png;base64,{TINY_PNG_BASE64}");
    let md = format!("![dot]({data_uri})\n");
    let source = MarkdownImageSource::DataUri(SharedString::from(data_uri));

    let (view, mut vcx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/DATA.md"),
            "DATA.md".to_string(),
            None,
            md,
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });
    let vcx = &mut vcx;
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let cache_entity = view.read_with(vcx, |v, _| v.image_cache.clone());
    assert!(
        cache_entity.read_with(vcx, |c, _| c.has_loaded_for_test(&source)),
        "base64 data URI image should decode into the shared cache"
    );
}
