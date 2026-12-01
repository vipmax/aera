use super::*;
use gpui::TestAppContext;

#[gpui::test]
fn renders_and_supports_select_all_copy_and_search(cx: &mut TestAppContext) {
    cx.update(init);
    let md = "# Title\n\nHello **Markdown** world.\n\n```rust\nlet x = 42;\n```\n";
    let (view, cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });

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

    let (view, cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            md_path.clone(),
            "docs/guide.md".to_string(),
            Some(dir.clone()),
            "# Section\n".to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });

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
    let (view, cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });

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

    // Open search via Cmd+F, type query, cycle matches with Cmd+G / Cmd+Shift+G.
    cx.simulate_keystrokes("cmd-f a l p h a");
    assert!(view.read_with(cx, |v, _| v.is_search_open()));
    assert_eq!(view.read_with(cx, |v, _| v.search_match_count()), 2);
    assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(0));

    cx.simulate_keystrokes("cmd-g");
    assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(1));

    cx.simulate_keystrokes("cmd-shift-g");
    assert_eq!(view.read_with(cx, |v, _| v.current_match_index()), Some(0));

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
    let (_view, cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            dir.join("README.md"),
            "README.md".to_string(),
            Some(dir.clone()),
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });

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
---\n\
title: test\n\
---\n\
\n\
# Main Title\n\
\n\
Intro paragraph with `inline` code.\n\
\n\
![first image](https://example.com/one.png)\n\
\n\
---\n\
\n\
## Features\n\
\n\
* **Alpha**: First item\n\
  * Nested item\n\
* **Beta**: Second item\n\
\n\
> Quoted paragraph\n\
\n\
![second image](https://example.com/two.png)\n\
\n\
| Col A | Col B |\n\
| --- | --- |\n\
| Cell 1 | Cell 2 |\n\
\n\
```rust\nlet n = 1;\n```\n\
\n\
Footnote ref[^1].\n\
\n\
[^1]: Footnote body text.\n\
";
    let (view, cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });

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
# aera\n\
\n\
Intro paragraph.\n\
\n\
![aera workspace](https://example.com/workspace.png)\n\
\n\
## Features\n\
\n\
* **Project Files**: Powered by `aera-multibuffer`.\n\
* **Git History Graph**: Topological commit graph.\n\
* **Integrated Terminal**: Built-in PTY terminal.\n\
";
    let (view, cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/README.md"),
            "README.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });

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
    let (view, cx) = cx.add_window_view(|_, cx| {
        MarkdownPreviewView::new(
            PathBuf::from("/tmp/CODE_CACHE.md"),
            "CODE_CACHE.md".to_string(),
            None,
            md.to_string(),
            Arc::new(MarkdownPreviewTheme::default()),
            cx,
        )
    });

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
