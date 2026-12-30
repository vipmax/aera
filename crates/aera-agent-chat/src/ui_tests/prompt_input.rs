use std::io::Cursor;
use std::path::PathBuf;
use std::time::Duration;

use aera_ui::{SubmitPrompt, TextInput};
use gpui::{
    AppContext as _, ClipboardEntry, ClipboardItem, EntityInputHandler as _, ExternalPaths,
    FileDropEvent, Focusable as _, Image, ImageFormat, Modifiers, MouseButton, PinchEvent, Render,
    ScrollDelta, ScrollEvent, ScrollSource, Styled as _, TestAppContext,
    TestBackgroundExecutorExt as _, TouchPhase, VisualTestContext, div, point,
    prelude::ParentElement as _, px, size,
};

use crate::chat_view::{ChatView, bind_chat_keys};
use crate::inline_image::{
    INLINE_IMAGE_MARKER, INLINE_IMAGE_MAX_DIM, clear_recorded_image_bounds,
    take_recorded_image_bounds,
};
use crate::text_input::{self, PromptInput, PromptPart};

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn make_test_jpeg(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(width, height, image::Rgb([180, 90, 40]));
    let mut out = Vec::new();
    img.write_to(&mut Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .expect("encode test jpeg");
    out
}

fn make_test_png(width: u32, height: u32) -> Vec<u8> {
    let img = image::RgbaImage::from_pixel(width, height, image::Rgba([45, 130, 210, 255]));
    let mut png_bytes = Vec::new();
    img.write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
        .expect("encode test png");
    png_bytes
}

fn setup_focused_chat_input(
    cx: &mut TestAppContext,
) -> (
    gpui::Entity<ChatView>,
    gpui::Entity<PromptInput>,
    VisualTestContext,
) {
    cx.update(text_input::bind_keys);
    cx.update(bind_chat_keys);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let input = cx.update(|window, cx| {
        let input = view.read(cx).input_state.clone();
        window.focus(&input.focus_handle(cx), cx);
        window.draw(cx).clear(cx);
        input
    });
    (view, input, cx)
}

#[gpui::test]
fn test_prompt_input_keyboard_editing_word_ops_and_unicode_emoji(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;

    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("hello привет 😀 world", cx);
        });
        window.draw(cx).clear(cx);
    });

    // End -> cursor at end, Alt+Left skips "world", then Alt+Left skips emoji 😀.
    cx.simulate_keystrokes("end");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.core.cursor_offset(), inp.value().len());
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("alt-left"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(&inp.value()[inp.core.cursor_offset()..], "world");
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("alt-left"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(&inp.value()[inp.core.cursor_offset()..], "😀 world");
    });

    // Alt+Shift+Right selects emoji.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("alt-shift-right"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(&inp.value()[inp.core.selected_range.clone()], "😀");
    });

    // Collapse left, move to end of "привет", Alt+Backspace deletes "привет".
    cx.simulate_keystrokes("left left");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(&inp.value()[..inp.core.cursor_offset()], "hello привет");
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("alt-backspace"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "hello  😀 world");
    });

    // Home, Alt+Delete deletes "hello", Cmd+A + Backspace clears buffer cleanly.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("home alt-delete"));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "  😀 world");
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-a backspace"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "");
        assert_eq!(inp.core.selected_range, 0..0);
    });

    // DeleteToLineStart (Cmd+Backspace on macOS) deletes to start of current line, then joins lines.
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("первая строка\nвторая строка", cx);
        });
    });
    #[cfg(target_os = "macos")]
    {
        cx.simulate_keystrokes("cmd-backspace");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "первая строка\n"
        );
        cx.simulate_keystrokes("cmd-backspace");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "первая строка"
        );
        cx.simulate_keystrokes("cmd-z");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "первая строка\n"
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::text_input::DeleteToLineStart), cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "первая строка\n"
        );
    }

    // MoveToLineStart/End and SelectToLineStart/End (Cmd+Arrow / Cmd+Shift+Arrow on macOS).
    let multiline = "первая строка\nвторая строка";
    let line1_end = "первая строка".len();
    let line2_start = "первая строка\n".len();
    let line2_mid = line2_start + "вторая ".len();
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value(multiline, cx);
            inp.core.move_to(line2_mid);
            cx.notify();
        });
    });
    #[cfg(target_os = "macos")]
    {
        cx.simulate_keystrokes("cmd-left");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            line2_start..line2_start
        );
        cx.simulate_keystrokes("cmd-right");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            multiline.len()..multiline.len()
        );
        cx.simulate_keystrokes("cmd-shift-left");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            line2_start..multiline.len()
        );
        cx.simulate_keystrokes("cmd-left cmd-shift-right");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            line2_start..multiline.len()
        );
        cx.simulate_keystrokes("cmd-left left cmd-left");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            0..0
        );
        cx.simulate_keystrokes("cmd-right");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            line1_end..line1_end
        );
    }
    #[cfg(not(target_os = "macos"))]
    {
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::text_input::MoveToLineStart), cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            line2_start..line2_start
        );
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::text_input::SelectToLineEnd), cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            line2_start..multiline.len()
        );
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::text_input::MoveToLineStart), cx);
            window.dispatch_action(Box::new(crate::text_input::MoveToLineEnd), cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            multiline.len()..multiline.len()
        );
        cx.update(|window, cx| {
            window.dispatch_action(Box::new(crate::text_input::SelectToLineStart), cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            line2_start..multiline.len()
        );
        let _ = line1_end;
    }

    // Doc edges, Shift+Up/Down, Shift+Home/End, DeleteToLineEnd, and macOS Emacs shortcuts.
    let doc = "alpha one\nbeta two\ngamma three";
    let doc_line1_end = "alpha one".len();
    let doc_line2_start = "alpha one\n".len();
    let doc_line2_end = doc_line2_start + "beta two".len();
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value(doc, cx);
            inp.core.move_to(doc_line2_start + 4);
            cx.notify();
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes("shift-home");
    assert_eq!(
        input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
        0..(doc_line2_start + 4)
    );
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.core.move_to(doc_line2_end);
            cx.notify();
        });
    });
    cx.simulate_keystrokes("shift-end");
    assert_eq!(
        input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
        doc_line2_end..doc.len()
    );
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.core.move_to(doc_line2_start);
            cx.notify();
        });
    });
    cx.simulate_keystrokes("shift-up");
    assert!(input.read_with(cx, |inp, _| inp.core.selected_range.start < doc_line2_start));
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.core.move_to(doc_line2_start);
            cx.notify();
        });
    });
    cx.simulate_keystrokes("shift-down");
    assert!(input.read_with(cx, |inp, _| inp.core.selected_range.end > doc_line2_end));

    #[cfg(target_os = "macos")]
    {
        cx.simulate_keystrokes("cmd-up");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            0..0
        );
        cx.simulate_keystrokes("cmd-shift-down");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            0..doc.len()
        );
        cx.simulate_keystrokes("cmd-down cmd-shift-up");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            0..doc.len()
        );
        cx.update(|_, cx| {
            input.update(cx, |inp, cx| {
                inp.core.move_to(doc_line2_start + 4);
                cx.notify();
            });
        });
        cx.simulate_keystrokes("ctrl-a");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            doc_line2_start..doc_line2_start
        );
        cx.simulate_keystrokes("ctrl-e");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.core.selected_range.clone()),
            doc_line2_end..doc_line2_end
        );
        cx.simulate_keystrokes("ctrl-p");
        assert!(input.read_with(cx, |inp, _| inp.core.cursor_offset() <= doc_line1_end));
        cx.simulate_keystrokes("ctrl-n");
        assert!(input.read_with(cx, |inp, _| {
            let off = inp.core.cursor_offset();
            off >= doc_line2_start && off <= doc_line2_end
        }));
        cx.update(|_, cx| {
            input.update(cx, |inp, cx| {
                inp.set_value("foo bar\nbaz", cx);
                inp.core.move_to(3);
                cx.notify();
            });
        });
        cx.simulate_keystrokes("ctrl-k");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "foo\nbaz"
        );
        cx.simulate_keystrokes("cmd-delete");
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "foobaz"
        );
        cx.simulate_keystrokes("ctrl-u");
        assert_eq!(input.read_with(cx, |inp, _| inp.value().to_string()), "baz");
        cx.simulate_keystrokes("ctrl-f ctrl-d");
        assert_eq!(input.read_with(cx, |inp, _| inp.value().to_string()), "bz");
        cx.simulate_keystrokes("ctrl-b ctrl-f ctrl-h");
        assert_eq!(input.read_with(cx, |inp, _| inp.value().to_string()), "z");
        cx.simulate_keystrokes("ctrl-e ctrl-w");
        assert_eq!(input.read_with(cx, |inp, _| inp.value().to_string()), "");
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = doc_line1_end;
        cx.update(|window, cx| {
            input.update(cx, |inp, cx| {
                inp.set_value("foo bar\nbaz", cx);
                inp.core.move_to(3);
                cx.notify();
            });
            window.dispatch_action(Box::new(crate::text_input::DeleteToLineEnd), cx);
        });
        assert_eq!(
            input.read_with(cx, |inp, _| inp.value().to_string()),
            "foo\nbaz"
        );
    }
}

#[gpui::test]
fn test_prompt_input_newline_submit_and_empty_guard(cx: &mut TestAppContext) {
    let (view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let initial_len = cx.update(|_, cx| view.read(cx).model.items.len());

    // Whitespace-only input must not be considered sendable and Enter must not submit.
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("   \t  ", cx);
        });
        assert!(!input.read(cx).has_sendable_content());
    });
    cx.simulate_keystrokes("shift-enter");
    cx.update(|_, cx| {
        assert!(!input.read(cx).has_sendable_content());
        assert_eq!(input.read(cx).value(), "   \t  \n");
    });
    cx.simulate_keystrokes("enter");
    cx.update(|_, cx| {
        assert_eq!(
            view.read(cx).model.items.len(),
            initial_len,
            "whitespace-only input must not submit a chat turn"
        );
    });

    // Clear, type real multiline message using Shift+Enter & Alt+Enter, then submit via Enter.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-a backspace"));
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "f i r s t shift-enter s e c o n d alt-enter t h i r d",
    ));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "first\nsecond\nthird");
        assert!(inp.has_sendable_content());
    });

    cx.simulate_keystrokes("enter");
    cx.run_until_parked();
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "", "input must clear after submit");
        assert!(inp.images().is_empty());
        assert!(
            view.read(cx).model.items.len() > initial_len,
            "submitting non-empty prompt must append chat item"
        );
    });
}

#[gpui::test]
fn test_prompt_input_clipboard_copy_cut_paste_crlf_and_marker_sanitization(
    cx: &mut TestAppContext,
) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(120, 90);

    // Paste CRLF + lone CR + stray U+FFFC text while an image is attached.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_image_bytes(png_bytes.clone(), "image/png", ImageFormat::PNG, window, cx);
            inp.core.move_to(0);
        });
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string(format!("one\r\ntwo{INLINE_IMAGE_MARKER}three\rfour")),
        );
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-v"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.images().len(), 1, "real image must remain intact");
        assert_eq!(
            inp.value(),
            format!("one\ntwothree\nfour{INLINE_IMAGE_MARKER}"),
            "pasted CRLF/CR must normalize to LF and stray U+FFFC must be stripped"
        );
        let parts = inp.parts();
        assert_eq!(parts.len(), 2);
        assert!(matches!(&parts[0], PromptPart::Text(t) if t == "one\ntwothree\nfour"));
        assert!(matches!(&parts[1], PromptPart::Image(_)));
    });

    // Direct insert_text_at_cursor must also strip stray U+FFFC in text.
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_text_at_cursor(&format!("!{INLINE_IMAGE_MARKER}?"), cx);
            assert_eq!(
                inp.value(),
                format!("one\ntwothree\nfour!?{INLINE_IMAGE_MARKER}")
            );
            assert_eq!(inp.value().matches(INLINE_IMAGE_MARKER).count(), 1);
        });
    });

    // Select all ("one...four!?" + image) -> Cmd+C copies clean text without U+FFFC.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-a cmd-c"));
    cx.update(|_, cx| {
        let clip = cx
            .read_clipboard(gpui::ClipboardKind::Standard)
            .and_then(|c| c.text());
        assert_eq!(clip.as_deref(), Some("one\ntwothree\nfour!?"));
    });

    // Cmd+X cuts both text and the attached image, and Cmd+Z restores both.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-x"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "");
        assert!(inp.images().is_empty());
        assert!(!inp.has_sendable_content());
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            inp.value(),
            format!("one\ntwothree\nfour!?{INLINE_IMAGE_MARKER}")
        );
        assert_eq!(inp.images().len(), 1);
    });
}

#[gpui::test]
fn test_prompt_input_clipboard_image_paste_and_parts_roundtrip(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(160, 120);

    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem {
                entries: vec![ClipboardEntry::Image(Image::from_bytes(
                    ImageFormat::PNG,
                    png_bytes.clone(),
                ))],
            },
        );
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-v"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.images().len(), 1);
        assert_eq!(inp.value(), format!("{INLINE_IMAGE_MARKER}"));
        assert!(inp.has_sendable_content());
        let parts = inp.parts();
        assert_eq!(parts.len(), 1);
        assert!(matches!(&parts[0], PromptPart::Image(_)));
    });

    // Roundtrip mixed text + images via set_parts, including stripping orphan markers from Text.
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            let img = inp.images()[0].clone();
            inp.set_parts(
                vec![
                    PromptPart::Text(format!("top{INLINE_IMAGE_MARKER}text")),
                    PromptPart::Image(img.clone()),
                    PromptPart::Text("bottom text".to_string()),
                    PromptPart::Image(img),
                ],
                cx,
            );
            let parts = inp.parts();
            assert_eq!(parts.len(), 4);
            assert!(matches!(&parts[0], PromptPart::Text(t) if t == "toptext"));
            assert!(matches!(&parts[1], PromptPart::Image(_)));
            assert!(matches!(&parts[2], PromptPart::Text(t) if t == "bottom text"));
            assert!(matches!(&parts[3], PromptPart::Image(_)));
        });
    });
}

#[gpui::test]
fn test_prompt_input_ime_composition_selection_bounds_and_commit(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;

    // 1. IME composition on an empty input: selection (4..4) must land at end of "にほんご".
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.replace_and_mark_text_in_range(None, "にほんご", Some(4..4), window, cx);
            assert_eq!(inp.value(), "にほんご");
            assert_eq!(inp.marked_text_range(window, cx), Some(0..4));
            let sel = inp
                .selected_text_range(false, window, cx)
                .expect("selected range");
            assert_eq!(sel.range, 4..4);
            assert!(!sel.reversed);
        });
        window.draw(cx).clear(cx);
    });

    // Verify bounds_for_range & character_index_for_point roundtrip inside marked text.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            let b = inp
                .bounds_for_range(2..2, gpui::Bounds::default(), window, cx)
                .expect("IME bounds_for_range must resolve");
            assert!(b.size.height > px(0.));
            let pt = gpui::point(b.left() + px(1.), b.top() + b.size.height * 0.5);
            let utf16_idx = inp
                .character_index_for_point(pt, window, cx)
                .expect("character index");
            assert_eq!(utf16_idx, 2);

            // Commit composition.
            inp.replace_text_in_range(None, "日本語", window, cx);
            assert_eq!(inp.value(), "日本語");
            assert_eq!(inp.marked_text_range(window, cx), None);
        });
    });

    // 2. Replace a longer selected ASCII range with a shorter IME string without OOB panic.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("hello very_long_selected_word", cx);
            let start = "hello ".len();
            let end = inp.value().len();
            inp.core.selected_range = start..end;
            inp.core.selection_reversed = true;

            inp.replace_and_mark_text_in_range(None, "あ", Some(1..1), window, cx);
            assert_eq!(inp.value(), "hello あ");
            assert_eq!(inp.core.selected_range, "hello あ".len().."hello あ".len());
            assert!(!inp.core.selection_reversed);

            // Replace marked "あ" with 4-byte emoji (2 UTF-16 code units).
            inp.replace_and_mark_text_in_range(None, "😀", Some(2..2), window, cx);
            assert_eq!(inp.value(), "hello 😀");
            assert_eq!(inp.core.selected_range, "hello 😀".len().."hello 😀".len());
            assert!(inp.value().is_char_boundary(inp.core.selected_range.start));

            let mut actual = None;
            let got = inp.text_for_range(6..8, &mut actual, window, cx);
            assert_eq!(got.as_deref(), Some("😀"));
            assert_eq!(actual, Some(6..8));

            // Inverted range must not panic.
            let mut actual_inv = None;
            let got_inv = inp.text_for_range(
                std::ops::Range { start: 8, end: 6 },
                &mut actual_inv,
                window,
                cx,
            );
            assert_eq!(got_inv.as_deref(), Some("😀"));
        });
    });

    // Moving caret via Left cancels stale marked_range.
    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            assert_eq!(inp.marked_text_range(window, cx), None);
        });
    });
}

#[gpui::test]
fn test_prompt_input_undo_redo_with_images_and_typing_bursts(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(100, 80);

    // Coalesced word typing + whitespace break + image insert.
    cx.simulate_keystrokes("a b c space");
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
        });
    });
    cx.simulate_keystrokes("d e");

    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), format!("abc {INLINE_IMAGE_MARKER}de"));
        assert_eq!(inp.images().len(), 1);
    });

    // Undo "de" (coalesced burst) -> "abc \u{FFFC}".
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), format!("abc {INLINE_IMAGE_MARKER}"));
        assert_eq!(inp.images().len(), 1);
    });

    // Undo image insertion -> "abc ".
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "abc ");
        assert!(inp.images().is_empty());
    });

    // Undo space -> "abc", undo "abc" -> "".
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "abc");
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "");
    });

    // Redo back to image present.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "cmd-shift-z cmd-shift-z cmd-shift-z",
    ));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), format!("abc {INLINE_IMAGE_MARKER}"));
        assert_eq!(inp.images().len(), 1);
    });

    // Delete image via Backspace, then undo restores it.
    cx.simulate_keystrokes("backspace");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "abc ");
        assert!(inp.images().is_empty());
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), format!("abc {INLINE_IMAGE_MARKER}"));
        assert_eq!(inp.images().len(), 1);
    });

    // New edit clears redo stack.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z x cmd-shift-z"));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "abc x");
    });
}

#[gpui::test]
fn test_prompt_input_remove_image_preserves_subsequent_cursor_and_selection(
    cx: &mut TestAppContext,
) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(180, 120);

    let first_bounds = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
            inp.insert_text_at_cursor("alpha beta", cx);
            // Select "beta" after the image marker.
            let beta_start = inp.value().find("beta").expect("beta");
            inp.core.selected_range = beta_start..(beta_start + "beta".len());
        });
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()[0]
    });

    // Click the '×' remove button on the image.
    let rm_pt = gpui::point(first_bounds.right() - px(10.), first_bounds.top() + px(10.));
    cx.simulate_click(rm_pt, Modifiers::default());
    cx.run_until_parked();

    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert!(inp.images().is_empty());
        assert_eq!(inp.value(), "alpha beta");
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            "beta",
            "removing preceding image must shift subsequent selected_range left by marker length"
        );
    });
}

#[gpui::test]
fn test_prompt_input_vertical_arrows_cross_inline_images(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(300, 200);

    // Case 1: text -> image -> text ("top line\n\u{FFFC}\nbottom line").
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("top line\n", cx);
            inp.insert_image_bytes(png_bytes.clone(), "image/png", ImageFormat::PNG, window, cx);
            inp.insert_text_at_cursor("\nbottom line", cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Cursor is at end of "bottom line". Step Up across blank line + image gap.
    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        let img_end = inp.value().find(INLINE_IMAGE_MARKER).expect("marker") + 3;
        assert_eq!(inp.core.cursor_offset(), img_end);
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        let img_start = inp.value().find(INLINE_IMAGE_MARKER).expect("marker");
        assert!(
            inp.core.cursor_offset() <= img_start,
            "pressing Up below an inline image must cross above it (cursor={}, img_start={img_start})",
            inp.core.cursor_offset()
        );
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert!(
            inp.core.cursor_offset() <= "top line".len(),
            "second Up must reach 'top line' (cursor={})",
            inp.core.cursor_offset()
        );
    });

    // Step Down back across the image onto the post-image segment and into "bottom line".
    cx.simulate_keystrokes("down down down");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        let bottom_start = inp.value().find("bottom line").expect("bottom");
        assert!(
            inp.core.cursor_offset() >= bottom_start,
            "Down arrows must cross image back into 'bottom line' (cursor={})",
            inp.core.cursor_offset()
        );
    });

    // Case 2: leading image ("\u{FFFC}bottom"): Up from "bottom" reaches offset 0 before image.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
            inp.insert_text_at_cursor("bottom", cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    cx.simulate_keystrokes("up");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            input.read(cx).core.cursor_offset(),
            0,
            "Up from segment below leading image must reach offset 0"
        );
    });
    cx.simulate_keystrokes("down");
    cx.update(|_, cx| {
        assert!(
            input.read(cx).core.cursor_offset() >= 3,
            "Down from before leading image must cross into post-image text"
        );
    });
}

#[gpui::test]
fn test_prompt_input_sync_from_peer_and_revisions(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(96, 96);

    cx.update(|window, cx| {
        let peer = cx.new(|cx| PromptInput::new("Peer", cx));
        peer.update(cx, |p, cx| {
            p.set_value("hello ", cx);
            p.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
        });

        let (peer_text, peer_imgs) = {
            let p = peer.read(cx);
            (p.value().to_string(), p.images())
        };

        input.update(cx, |inp, cx| {
            let rev0 = inp.content_revision();
            let lrev0 = inp.layout_revision();

            assert!(inp.sync_from_peer(&peer_text, &peer_imgs, cx));
            assert!(inp.content_revision() > rev0);
            assert!(inp.layout_revision() > lrev0);
            assert_eq!(inp.value(), peer_text.as_str());
            assert_eq!(inp.images().len(), 1);

            // Second identical sync_from_peer must be a zero-bump no-op.
            let rev1 = inp.content_revision();
            let lrev1 = inp.layout_revision();
            assert!(!inp.sync_from_peer(&peer_text, &peer_imgs, cx));
            assert_eq!(inp.content_revision(), rev1);
            assert_eq!(inp.layout_revision(), lrev1);
        });
    });
}

#[gpui::test]
fn test_prompt_input_mouse_drag_after_image_and_shift_click(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(120, 90);

    let (alpha_pt, gamma_pt) = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
            inp.insert_text_at_cursor("alpha beta gamma", cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let inp = input.read(cx);
        let seg = inp
            .segment_layouts
            .iter()
            .find(|s| !s.range.is_empty())
            .expect("non-empty segment after image");
        let line = seg.lines.first().expect("line");
        let lh = inp.effective_line_height();
        let a_local = "al".len();
        let g_local = "alpha beta gam".len();
        let pa = line.position_for_index(a_local, lh).unwrap_or_default();
        let pg = line.position_for_index(g_local, lh).unwrap_or_default();
        (
            gpui::point(
                seg.bounds.left() + pa.x + px(2.),
                seg.bounds.top() + lh * 0.5,
            ),
            gpui::point(
                seg.bounds.left() + pg.x + px(2.),
                seg.bounds.top() + lh * 0.5,
            ),
        )
    });

    cx.simulate_mouse_down(alpha_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(alpha_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_down(
        gamma_pt,
        MouseButton::Left,
        Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    cx.simulate_mouse_up(gamma_pt, MouseButton::Left, Modifiers::default());

    cx.update(|_, cx| {
        let inp = input.read(cx);
        let sel = &inp.value()[inp.core.selected_range.clone()];
        assert!(
            sel.contains("ha beta ga"),
            "shift-click after image must select range in post-image segment, got {sel:?}"
        );
    });
}

#[gpui::test]
fn test_prompt_input_shaping_cache_skips_reshaping_on_blink_nav_and_selection(
    cx: &mut TestAppContext,
) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;

    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value(
                "alpha beta gamma\nsecond wrapped line for cache hit test",
                cx,
            );
        });
        // Warm both layout & prepaint caches cleanly.
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let settled_shapes = cx.update(|_, cx| input.read(cx).shape_count());
    assert!(
        settled_shapes >= 1,
        "initial render must shape non-empty text at least once"
    );

    // Caret blink toggle + repeated idle draws must perform ZERO additional shaping.
    cx.update(|window, cx| {
        for _ in 0..4 {
            input.update(cx, |inp, cx| {
                inp.core.cursor_visible = !inp.core.cursor_visible;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        }
    });
    cx.update(|_, cx| {
        assert_eq!(
            input.read(cx).shape_count(),
            settled_shapes,
            "caret blink frames must reuse cached WrappedLine slice with 0 shaping passes"
        );
    });

    // Cursor navigation and selection changes must perform ZERO additional shaping.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "home right alt-right shift-right cmd-a",
    ));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(
            input.read(cx).shape_count(),
            settled_shapes,
            "arrow movement and selection must incur 0 shaping passes"
        );
    });

    // Typing a character bumps content_revision and cleanly invalidates cache.
    cx.simulate_keystrokes("right !");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(
            input.read(cx).shape_count() > settled_shapes,
            "text mutation must invalidate shaping cache and re-shape"
        );
    });
}

#[test]
fn test_inline_image_and_prompt_cache_budgets() {
    use crate::inline_image::InlineImage;
    use std::mem::size_of;

    assert!(size_of::<InlineImage>() <= 64);
    assert!(size_of::<PromptPart>() <= 64);
    assert!(size_of::<PromptInput>() <= 512);
}

#[gpui::test]
fn test_prompt_input_external_paths_drop_paste_and_async_oversized_resize(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;

    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp_dir =
        std::env::temp_dir().join(format!("aera_prompt_test_{}_{}", std::process::id(), uniq));
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");
    let _guard = TempDirGuard(temp_dir.clone());

    let txt_path = temp_dir.join("notes.txt");
    let png_path = temp_dir.join("shot.png");
    let jpg_path = temp_dir.join("photo.jpg");
    let missing_png = temp_dir.join("missing.png");
    std::fs::write(&txt_path, b"plain text").expect("write txt");
    std::fs::write(&png_path, make_test_png(120, 80)).expect("write png");
    std::fs::write(&jpg_path, make_test_jpeg(160, 90)).expect("write jpg");

    // 1. Pasting missing ExternalPaths falls through to ClipboardEntry::String fallback,
    //    while existing non-image ExternalPaths attach as inline file pills.
    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem {
                entries: vec![
                    ClipboardEntry::ExternalPaths(ExternalPaths(smallvec::smallvec![
                        missing_png.clone()
                    ])),
                    ClipboardEntry::String(gpui::ClipboardString::new("fallback text".to_string())),
                ],
            },
        );
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-v"));
    cx.run_until_parked();
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "fallback text");
        assert!(inp.images().is_empty());
        assert_eq!(inp.files().len(), 0);
    });

    // 2. Pasting ExternalPaths with valid txt + missing path + valid png attaches txt as file
    //    pill and png as inline image while skipping the missing path.
    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                    smallvec::smallvec![txt_path.clone(), missing_png.clone(), png_path.clone()],
                ))],
            },
        );
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-v"));
    cx.run_until_parked();
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.files().len(), 1);
        assert_eq!(inp.files()[0].path.as_ref(), txt_path.as_path());
        assert_eq!(inp.images().len(), 1);
        assert_eq!(inp.images()[0].mime_type, "image/png");
        assert_eq!(
            inp.value(),
            format!("fallback text{INLINE_IMAGE_MARKER}{INLINE_IMAGE_MARKER}")
        );
    });

    // 3. Empty/non-image insert_image_paths is a no-op, and drag-and-drop attaches valid JPEG.
    let drop_center = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_image_paths(&ExternalPaths(smallvec::smallvec![txt_path]), window, cx);
            inp.insert_image_paths(&ExternalPaths(smallvec::smallvec![missing_png]), window, cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let seg = &input.read(cx).segment_layouts[0];
        seg.bounds.center()
    });
    cx.run_until_parked();
    cx.simulate_mouse_move(drop_center, None, Modifiers::default());
    cx.simulate_event(FileDropEvent::Entered {
        position: drop_center,
        paths: ExternalPaths(smallvec::smallvec![jpg_path]),
    });
    cx.simulate_event(FileDropEvent::Submit {
        position: drop_center,
    });
    cx.run_until_parked();
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.images().len(), 2);
        assert_eq!(inp.images()[1].mime_type, "image/jpeg");
    });

    // 4. Pasting oversized (> 1568px) clipboard PNG triggers background async downscale.
    let big_png = make_test_png(2000, 1000);
    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem {
                entries: vec![ClipboardEntry::Image(Image::from_bytes(
                    ImageFormat::PNG,
                    big_png,
                ))],
            },
        );
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-v"));
    cx.run_until_parked();
    cx.update(|_, cx| {
        let inp = input.read(cx);
        let imgs = inp.images();
        assert_eq!(imgs.len(), 3);
        let last = imgs.last().expect("resized image");
        assert!(u32::from(last.width) <= INLINE_IMAGE_MAX_DIM);
        assert_eq!(
            (u32::from(last.width), u32::from(last.height)),
            (INLINE_IMAGE_MAX_DIM, 784)
        );
    });
}

#[gpui::test]
fn test_prompt_input_zoom_scroll_pinch_reset_width_clamp_and_prune(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(400, 300);

    let img_bounds = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
        });
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()[0]
    });

    let img_id = cx.update(|_, cx| input.read(cx).images()[0].id);

    // Unknown ID & negligible zoom factor must be clean no-ops.
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            let zrev = inp.zoom_revision();
            inp.zoom_image_by(999_999, 1.25, 0.08, cx);
            assert_eq!(inp.zoom_revision(), zrev);
            inp.zoom_image_by(img_id, 1.0001, 0.0, cx);
            assert_eq!(inp.zoom_revision(), zrev);
        });
    });

    // Ctrl+Scroll over image zooms in and flashes the zoom pill.
    cx.simulate_event(ScrollEvent {
        position: img_bounds.center(),
        delta: ScrollDelta::Lines(point(0.0, 2.0)),
        modifiers: Modifiers {
            control: true,
            ..Modifiers::default()
        },
        touch_phase: TouchPhase::Moved,
        source: ScrollSource::Pointer,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert!(inp.image_zoom(img_id) > 1.01);
        assert!(inp.image_zoom_pill_visible(img_id));
    });

    // Pinch gesture over image zooms further.
    let zoom_before_pinch = cx.update(|_, cx| input.read(cx).image_zoom(img_id));
    cx.simulate_event(PinchEvent {
        position: img_bounds.center(),
        delta: 0.15,
        modifiers: Modifiers::default(),
        phase: TouchPhase::Moved,
    });
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(input.read(cx).image_zoom(img_id) > zoom_before_pinch);
    });

    // Advance clock past ZoomPillTimer delay (1s) so auto-hide timer runs cleanly.
    cx.background_executor()
        .advance_clock(Duration::from_millis(1200));
    cx.run_until_parked();
    cx.update(|_, cx| {
        assert!(!input.read(cx).image_zoom_pill_visible(img_id));
    });

    // Narrow window below zoomed image width exercises disp_w > avail_w clamping in render.
    cx.simulate_resize(size(px(260.), px(500.)));
    cx.run_frame();
    cx.update(|window, cx| {
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let b = take_recorded_image_bounds()[0];
        assert!(b.size.width <= px(260.));
    });

    // Restore wide window so zoom > 1.0 is permitted, then exercise zoom pill '+', '-', and 'reset' buttons.
    cx.simulate_resize(size(px(900.), px(700.)));
    cx.run_frame();
    let img_bounds_wide = cx.update(|window, cx| {
        input.update(cx, |inp, cx| inp.reset_image_zoom(img_id, cx));
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()[0]
    });
    // Hover zoom pill '+' -> zoom in, then '-' -> zoom out, then 'reset' -> 100%.
    cx.simulate_click(
        point(
            img_bounds_wide.right() - px(17.),
            img_bounds_wide.bottom() - px(17.),
        ),
        Modifiers::default(),
    );
    let zoomed_in_bounds = cx.update(|window, cx| {
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        assert!(input.read(cx).image_zoom(img_id) > 1.15);
        take_recorded_image_bounds()[0]
    });
    cx.simulate_click(
        point(
            zoomed_in_bounds.right() - px(72.),
            zoomed_in_bounds.bottom() - px(17.),
        ),
        Modifiers::default(),
    );
    let zoomed_out_bounds = cx.update(|window, cx| {
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        assert!((input.read(cx).image_zoom(img_id) - 1.0).abs() < 0.01);
        take_recorded_image_bounds()[0]
    });
    cx.simulate_click(
        point(
            zoomed_out_bounds.right() - px(17.),
            zoomed_out_bounds.bottom() - px(17.),
        ),
        Modifiers::default(),
    );
    let bounds_before_reset = cx.update(|window, cx| {
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        assert!(input.read(cx).image_zoom(img_id) > 1.15);
        take_recorded_image_bounds()[0]
    });
    cx.simulate_click(
        point(
            bounds_before_reset.right() - px(44.),
            bounds_before_reset.bottom() - px(17.),
        ),
        Modifiers::default(),
    );
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!((input.read(cx).image_zoom(img_id) - 1.0).abs() < 0.01);
    });
    // Reset zoom & snap back near 1.0 clears zoom entry cleanly, and backspace prunes zooms + pill.
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.reset_image_zoom(img_id, cx);
            assert!((inp.image_zoom(img_id) - 1.0).abs() < 0.001);
            // Calling reset again when already at 1.0 is a clean no-op.
            let zrev = inp.zoom_revision();
            inp.reset_image_zoom(img_id, cx);
            assert_eq!(inp.zoom_revision(), zrev);

            // Slight zoom then gesture step toward 1.0 hits remove_zoom_entry snap path.
            inp.zoom_image_by(img_id, 1.05, 0.0, cx);
            assert!(inp.image_zoom(img_id) > 1.04);
            inp.zoom_image_by(img_id, 1.0 / 1.05, 0.035, cx);
            assert_eq!(inp.image_zoom(img_id), 1.0);

            // Leave active zoom + pill and delete via Backspace to verify zoom & pill pruning.
            inp.zoom_image_by(img_id, 1.25, 0.08, cx);
            assert!(inp.image_zoom_pill_visible(img_id));
        });
    });

    cx.simulate_keystrokes("backspace");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert!(inp.images().is_empty());
        assert_eq!(inp.image_zoom(img_id), 1.0);
        assert!(!inp.image_zoom_pill_visible(img_id));
    });
}

#[gpui::test]
fn test_prompt_input_mid_ime_image_only_clipboard_soft_wrap_and_actions(cx: &mut TestAppContext) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(100, 80);

    // 1. Mid-text IME composition (pre + marked + post -> SegmentRuns::Three) & unmark_text.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            assert_eq!(
                inp.selected_text_range(false, window, cx).map(|s| s.range),
                Some(0..0)
            );
            // Actions before first render with empty content cover early returns.
            inp.set_top_padding(Some(8.0), cx);
            inp.set_placeholder("Ask anything...", cx);
            assert!(format!("{inp:?}").contains("PromptInput"));

            inp.set_value("prefix middle suffix", cx);
            let mid_start = "prefix ".len();
            let mid_end = "prefix middle".len();
            inp.replace_and_mark_text_in_range(
                Some(mid_start..mid_end),
                "MID",
                Some(0..3),
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
        input.update(cx, |inp, cx| {
            // Also test (has_pre=false, has_post=true) -> SegmentRuns::Two.
            inp.unmark_text(window, cx);
            assert_eq!(inp.marked_text_range(window, cx), None);
            inp.replace_and_mark_text_in_range(Some(0..6), "PRE", Some(0..3), window, cx);
        });
        window.draw(cx).clear(cx);
        input.update(cx, |inp, cx| {
            inp.unmark_text(window, cx);
        });
    });

    // 2. Empty-edge & selection-collapse keyboard actions on PromptInput.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "home backspace alt-backspace",
    ));
    cx.simulate_keystrokes("shift-right shift-left");
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("end delete alt-delete"));
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("alt-left alt-shift-right"));
    cx.update(|_, cx| {
        assert!(!input.read(cx).core.selected_range.is_empty());
    });
    // Non-empty selection collapsed via right / alt-left / alt-right + select_to_prev_word.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "right alt-shift-left alt-left cmd-a alt-right",
    ));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.core.cursor_offset(), inp.value().len());
    });
    // Forward Delete inside word + empty undo/redo/paste/copy/cut.
    cx.simulate_keystrokes("home delete");
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "RE MID suffix");
    });

    // 3. set_parts single-image zero-alloc path, marker-only text stripping, and image-only Copy/Cut.
    cx.update(|window, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("preserve-clipboard".to_string()),
        );
        input.update(cx, |inp, cx| {
            inp.insert_text_at_cursor(&format!("{INLINE_IMAGE_MARKER}"), cx);
            inp.insert_image_bytes(png_bytes.clone(), "image/png", ImageFormat::PNG, window, cx);
            let img = inp.images()[0].clone();

            inp.set_parts(vec![PromptPart::Image(img.clone())], cx);
            assert_eq!(inp.value(), format!("{INLINE_IMAGE_MARKER}"));
            assert_eq!(inp.images().len(), 1);
            assert!(inp.has_sendable_content());

            // Copy & cut when ONLY image is selected must not clobber clipboard with "".
            inp.select_all_text(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c"));
    cx.update(|_, cx| {
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("preserve-clipboard")
        );
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-x"));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert!(inp.images().is_empty());
        assert_eq!(inp.value(), "");
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("preserve-clipboard")
        );
    });

    // set_parts with empty vec & orphan marker text-only + image leaves clean state.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
            let img = inp.images()[0].clone();
            inp.set_parts(
                vec![
                    PromptPart::Image(img),
                    PromptPart::Text(format!("{INLINE_IMAGE_MARKER}")),
                ],
                cx,
            );
            assert_eq!(inp.value(), format!("{INLINE_IMAGE_MARKER}"));
            inp.set_parts(
                vec![PromptPart::Text(format!("ok{INLINE_IMAGE_MARKER}now"))],
                cx,
            );
            assert_eq!(inp.value(), "oknow");
            assert!(inp.has_sendable_content());
            // Multi-part with only markers produces clean empty buffer and preserves undo snapshot.
            inp.set_parts(
                vec![
                    PromptPart::Text(format!("{INLINE_IMAGE_MARKER}")),
                    PromptPart::Text(format!("{INLINE_IMAGE_MARKER}")),
                ],
                cx,
            );
            assert_eq!(inp.value(), "");
            assert!(!inp.has_sendable_content());
            inp.set_value(format!("{INLINE_IMAGE_MARKER}   "), cx);
            assert!(!inp.has_sendable_content());
            inp.set_value(format!("{INLINE_IMAGE_MARKER}hi"), cx);
            assert!(inp.has_sendable_content());
            inp.set_parts(Vec::new(), cx);
            assert_eq!(inp.value(), "");
            assert!(!inp.has_sendable_content());
        });
    });

    // 4. Single long paragraph soft-wrapping across 3+ visual lines exercises SelectionQuads::Many.
    cx.simulate_resize(size(px(320.), px(500.)));
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value(
                "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi omicron pi rho sigma",
                cx,
            );
            inp.select_all_text(cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        let seg = &inp.segment_layouts[0];
        let wrapped_height = seg.lines[0].size(inp.effective_line_height()).height;
        assert!(
            wrapped_height >= inp.effective_line_height() * 3.0,
            "paragraph must soft-wrap across >=3 visual lines, got height {wrapped_height:?}"
        );
    });
    cx.simulate_keystrokes("up down");
}

#[gpui::test]
fn test_plain_text_input_full_lifecycle(cx: &mut TestAppContext) {
    struct PlainInputHost {
        input: gpui::Entity<TextInput>,
        submitted: usize,
    }

    impl Render for PlainInputHost {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            div().size_full().p(px(12.)).child(self.input.clone())
        }
    }

    cx.update(aera_ui::init);
    let (host, mut cx) = cx.add_window_view(|window, cx| {
        let input = cx.new(|cx| TextInput::new("Search files...", cx).with_compact(true));
        let sub = cx.subscribe(
            &input,
            |this: &mut PlainInputHost, _, _: &SubmitPrompt, _| {
                this.submitted += 1;
            },
        );
        sub.detach();
        window.focus(&input.focus_handle(cx), cx);
        PlainInputHost {
            input,
            submitted: 0,
        }
    });
    let cx = &mut cx;

    let input = cx.update(|window, cx| {
        let input = host.read(cx).input.clone();
        input.update(cx, |inp, cx| {
            inp.set_top_padding(Some(4.0), cx);
            inp.set_placeholder("Find text...", cx);
            assert!(format!("{inp:?}").contains("TextInput"));
        });
        window.draw(cx).clear(cx);
        input
    });

    // Type text, navigate words & chars, select, undo/redo, copy/cut/paste CRLF, IME, mouse, submit.
    cx.simulate_keystrokes("h e l l o space w o r l d");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.value(), "hello world");
        assert!(inp.shape_count() >= 1);
    });

    // Blink + nav incur zero extra shaping passes on TextInput.
    let shapes_settled = cx.update(|_, cx| input.read(cx).shape_count());
    cx.background_executor()
        .advance_clock(Duration::from_millis(600));
    cx.run_until_parked();
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("left right alt-left alt-right shift-left shift-right alt-shift-left alt-shift-right home end"));
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(input.read(cx).shape_count(), shapes_settled);
    });

    // Up/Down on multiline text, Delete / Alt+Backspace / Alt+Delete / Undo / Redo.
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "cmd-a backspace a b shift-enter c d up down",
    ));
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "home delete alt-delete end alt-backspace cmd-z",
    ));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "\ncd");
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-shift-z"));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "\n");
    });

    // Copy, Cut, Paste CRLF normalization.
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("alpha beta", cx);
            inp.insert_text_at_cursor("", cx);
            inp.insert_text_at_cursor(" gamma", cx);
            inp.select_all_text(cx);
        });
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-c cmd-x"));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "");
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("alpha beta gamma")
        );
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("one\r\ntwo".to_string()),
        );
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-v"));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "one\ntwo");
    });

    // IME EntityInputHandler + bounds_for_range + character_index_for_point + mouse drag.
    let click_pts = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.replace_and_mark_text_in_range(None, "にほん", Some(3..3), window, cx);
            assert!(inp.marked_text_range(window, cx).is_some());
            let mut actual = None;
            assert_eq!(
                inp.text_for_range(4..7, &mut actual, window, cx).as_deref(),
                Some("two")
            );
            assert!(inp.selected_text_range(false, window, cx).is_some());
        });
        window.draw(cx).clear(cx);
        input.update(cx, |inp, cx| {
            let b = inp
                .bounds_for_range(0..1, gpui::Bounds::default(), window, cx)
                .expect("plain bounds_for_range");
            let idx = inp.character_index_for_point(b.center(), window, cx);
            assert!(idx.is_some());
            inp.unmark_text(window, cx);
            assert_eq!(inp.marked_text_range(window, cx), None);
        });
        let seg = input
            .read(cx)
            .segment_layout()
            .expect("segment_layout")
            .clone();
        (
            point(seg.bounds.left() + px(2.), seg.bounds.top() + px(6.)),
            point(seg.bounds.left() + px(24.), seg.bounds.top() + px(6.)),
        )
    });

    cx.simulate_mouse_down(click_pts.0, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(click_pts.1, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(click_pts.1, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        assert!(!input.read(cx).selected_range().is_empty());
    });

    // Soft-wrapped 3+ line paragraph with SelectAll exercises SelectionQuads::Many on PlainTextElement.
    cx.simulate_resize(size(px(280.), px(400.)));
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value(
                "alpha beta gamma delta epsilon zeta eta theta iota kappa lambda mu nu xi",
                cx,
            );
            inp.select_all_text(cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // Enter emits SubmitPrompt.
    cx.simulate_keystrokes("enter");
    cx.update(|_, cx| {
        assert_eq!(host.read(cx).submitted, 1);
    });
}

#[gpui::test]
fn test_prompt_input_context_menu_and_paste_plain_text(cx: &mut TestAppContext) {
    let (view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;

    let uniq = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temp_dir = std::env::temp_dir().join(format!(
        "aera_prompt_ctx_test_{}_{}",
        std::process::id(),
        uniq
    ));
    std::fs::create_dir_all(&temp_dir).expect("create temp dir");
    let _guard = TempDirGuard(temp_dir.clone());
    let png_path = temp_dir.join("shot.png");
    std::fs::write(&png_path, make_test_png(60, 40)).expect("write png");

    let right_click = |cx: &mut VisualTestContext, pt: gpui::Point<gpui::Pixels>| {
        cx.simulate_mouse_move(pt, None, Modifiers::default());
        cx.simulate_mouse_down(pt, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(pt, MouseButton::Right, Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
    };

    let click_menu_row = |cx: &mut VisualTestContext, row_id: &'static str| {
        let b = cx
            .debug_bounds(row_id)
            .unwrap_or_else(|| panic!("missing menu row bounds for {row_id}"));
        cx.simulate_mouse_move(b.center(), None, Modifiers::default());
        cx.simulate_click(b.center(), Modifiers::default());
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.draw(cx).clear(cx);
        });
    };

    // 1. Empty input + empty clipboard: menu opens on right-click, disabled items are no-ops, Escape closes.
    let empty_pt = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let seg = &input.read(cx).segment_layouts[0];
        point(seg.bounds.left() + px(8.), seg.bounds.top() + px(6.))
    });
    right_click(cx, empty_pt);
    assert!(cx.debug_bounds("prompt-context-menu").is_some());
    cx.update(|_, cx| {
        assert!(input.read(cx).context_menu_anchor().is_some());
    });
    for disabled_id in [
        "prompt-ctx-cut",
        "prompt-ctx-copy",
        "prompt-ctx-paste",
        "prompt-ctx-paste-plain",
        "prompt-ctx-select-all",
    ] {
        click_menu_row(cx, disabled_id);
        cx.update(|_, cx| {
            assert!(
                input.read(cx).context_menu_anchor().is_some(),
                "clicking disabled {disabled_id} must keep menu open"
            );
            assert_eq!(input.read(cx).value(), "");
        });
    }
    cx.simulate_keystrokes("escape");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(input.read(cx).context_menu_anchor().is_none());
    });
    assert!(cx.debug_bounds("prompt-context-menu").is_none());

    // 2. Right-clicking inside selection preserves it -> Copy -> right-click again -> Cut.
    let (inside_beta_pt, after_gamma_pt, start_pt) = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("alpha beta gamma", cx);
            let start = "alpha ".len();
            let end = "alpha beta".len();
            inp.core.selected_range = start..end;
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        let seg = &inp.segment_layouts[0];
        let line = &seg.lines[0];
        let lh = inp.effective_line_height();
        let beta_x = line
            .position_for_index("alpha be".len(), lh)
            .unwrap_or_default()
            .x;
        let end_x = line
            .position_for_index(inp.value().len(), lh)
            .unwrap_or_default()
            .x;
        (
            point(seg.bounds.left() + beta_x, seg.bounds.top() + lh * 0.5),
            point(
                seg.bounds.left() + end_x + px(8.),
                seg.bounds.top() + lh * 0.5,
            ),
            point(seg.bounds.left() + px(4.), seg.bounds.top() + lh * 0.5),
        )
    });

    right_click(cx, inside_beta_pt);
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.core.selected_range, "alpha ".len().."alpha beta".len());
        assert!(inp.context_menu_anchor().is_some());
    });
    click_menu_row(cx, "prompt-ctx-copy");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert!(inp.context_menu_anchor().is_none());
        assert_eq!(inp.value(), "alpha beta gamma");
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("beta")
        );
    });

    right_click(cx, inside_beta_pt);
    click_menu_row(cx, "prompt-ctx-cut");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert!(inp.context_menu_anchor().is_none());
        assert_eq!(inp.value(), "alpha  gamma");
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("beta")
        );
    });

    // 3. Right-click outside selection moves caret; second right-click repositions anchor;
    //    outside click dismisses via on_mouse_down_out; Select All + Paste replaces text.
    cx.update(|_, cx| {
        input.update(cx, |inp, _cx| {
            inp.core.selected_range = 0.."alpha".len();
        });
    });
    right_click(cx, after_gamma_pt);
    let first_anchor = cx.update(|_, cx| {
        let inp = input.read(cx);
        assert!(inp.core.selected_range.is_empty());
        assert_eq!(inp.core.cursor_offset(), "alpha  gamma".len());
        inp.context_menu_anchor().expect("menu open")
    });
    right_click(cx, start_pt);
    cx.update(|_, cx| {
        let next_anchor = input.read(cx).context_menu_anchor().expect("repositioned");
        assert_ne!(next_anchor, first_anchor);
    });
    // Left-click outside menu (top-left of window) dismisses menu cleanly.
    cx.simulate_mouse_move(point(px(12.), px(12.)), None, Modifiers::default());
    cx.simulate_click(point(px(12.), px(12.)), Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(input.read(cx).context_menu_anchor().is_none());
    });

    right_click(cx, start_pt);
    click_menu_row(cx, "prompt-ctx-select-all");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert!(inp.context_menu_anchor().is_none());
        assert_eq!(inp.core.selected_range, 0..inp.value().len());
    });

    cx.update(|_, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("one\r\ntwo".to_string()),
        );
    });
    right_click(cx, start_pt);
    click_menu_row(cx, "prompt-ctx-paste");
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).value(), "one\ntwo");
        assert!(input.read(cx).context_menu_anchor().is_none());
    });

    // 4. ExternalPaths([shot.png]): "Paste as Plain Text" & Cmd+Shift+V paste path text,
    //    whereas "Paste" attaches the inline image.
    let expected_path = png_path.to_string_lossy().into_owned();
    cx.update(|_, cx| {
        input.update(cx, |inp, cx| inp.set_value("", cx));
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem {
                entries: vec![ClipboardEntry::ExternalPaths(ExternalPaths(
                    smallvec::smallvec![png_path.clone()],
                ))],
            },
        );
    });
    right_click(cx, empty_pt);
    click_menu_row(cx, "prompt-ctx-paste-plain");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), expected_path);
        assert!(inp.images().is_empty());
        assert!(inp.context_menu_anchor().is_none());
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes(
        "cmd-a backspace cmd-shift-v",
    ));
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), expected_path);
        assert!(inp.images().is_empty());
    });

    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-a backspace"));
    right_click(cx, empty_pt);
    click_menu_row(cx, "prompt-ctx-paste");
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.images().len(), 1);
        assert_eq!(inp.value(), format!("{INLINE_IMAGE_MARKER}"));
    });

    // 5. Image-only selection: Copy is disabled (clipboard untouched, menu stays open), Cut removes image.
    cx.update(|window, cx| {
        cx.write_clipboard(
            gpui::ClipboardKind::Standard,
            ClipboardItem::new_string("keep-clip".to_string()),
        );
        input.update(cx, PromptInput::select_all_text);
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    right_click(cx, empty_pt);
    click_menu_row(cx, "prompt-ctx-copy");
    cx.update(|_, cx| {
        assert!(
            input.read(cx).context_menu_anchor().is_some(),
            "Copy must be disabled when only an inline image is selected"
        );
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("keep-clip")
        );
    });
    click_menu_row(cx, "prompt-ctx-cut");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert!(inp.context_menu_anchor().is_none());
        assert!(inp.images().is_empty());
        assert_eq!(inp.value(), "");
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text())
                .as_deref(),
            Some("keep-clip")
        );
    });

    // 6. Blur dismisses open context menu cleanly.
    right_click(cx, empty_pt);
    cx.update(|window, cx| {
        assert!(input.read(cx).context_menu_anchor().is_some());
        let view_focus = view.read(cx).focus_handle.clone();
        window.focus(&view_focus, cx);
        window.draw(cx).clear(cx);
        assert!(input.read(cx).context_menu_anchor().is_none());
    });
}

#[gpui::test]
fn test_prompt_input_leading_image_collapses_empty_leading_line_and_restores_on_nav(
    cx: &mut TestAppContext,
) {
    let (view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(220, 120);
    let composer_row_idx = cx.update(|_, cx| view.read(cx).model.items.len());

    let empty_top_offset = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let row_top = view
            .read(cx)
            .row_bounds(composer_row_idx)
            .expect("composer row bounds")
            .top();
        input.read(cx).segment_layouts[0].bounds.top() - row_top
    });

    // 1. Pasting an image first must align the image at `empty_top_offset` with no blank line above.
    let img_bounds = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_image_bytes(png_bytes.clone(), "image/png", ImageFormat::PNG, window, cx);
        });
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.segment_layouts.len(), 1);
        assert_eq!(inp.segment_layouts[0].range, 3..3);
        take_recorded_image_bounds()[0]
    });
    let img_top_offset = cx.update(|_, cx| {
        let row_top = view
            .read(cx)
            .row_bounds(composer_row_idx)
            .expect("composer row bounds")
            .top();
        img_bounds.top() - row_top
    });
    assert!(
        (f32::from(img_top_offset) - f32::from(empty_top_offset)).abs() <= 1.0,
        "leading image top offset {img_top_offset:?} must align with empty input top offset {empty_top_offset:?}"
    );

    // 2. Typing text after the image keeps the leading line collapsed.
    cx.simulate_keystrokes("o k");
    let img_after_type = cx.update(|window, cx| {
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.value(), format!("{INLINE_IMAGE_MARKER}ok"));
        assert_eq!(inp.segment_layouts.len(), 1);
        assert_eq!(inp.segment_layouts[0].range, 3..inp.value().len());
        let row_top = view
            .read(cx)
            .row_bounds(composer_row_idx)
            .expect("composer row bounds")
            .top();
        let b = take_recorded_image_bounds()[0];
        assert!((f32::from(b.top() - row_top) - f32::from(empty_top_offset)).abs() <= 1.0);
        b
    });

    // 3. Clicking to the right of the leading image keeps caret after the image (no layout jump).
    let beside_img = point(img_after_type.right() + px(24.), img_after_type.center().y);
    cx.simulate_click(beside_img, Modifiers::default());
    cx.update(|window, cx| {
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.core.cursor_offset(), 3);
        assert_eq!(inp.segment_layouts.len(), 1);
        let row_top = view
            .read(cx)
            .row_bounds(composer_row_idx)
            .expect("composer row bounds")
            .top();
        let b = take_recorded_image_bounds()[0];
        assert!((f32::from(b.top() - row_top) - f32::from(empty_top_offset)).abs() <= 1.0);
    });

    // 4. Reversed Shift+Left selection across the image must not pop open a blank leading line.
    cx.simulate_keystrokes("shift-left");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.core.selected_range, 0..3);
        assert!(inp.core.selection_reversed);
        assert_eq!(inp.segment_layouts.len(), 1);
    });

    // 5. Collapsing to offset 0 (Left/Home/Up) opens the leading line so text can be typed before.
    cx.simulate_keystrokes("left");
    cx.update(|window, cx| {
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.core.cursor_offset(), 0);
        assert_eq!(inp.core.selected_range, 0..0);
        assert_eq!(inp.segment_layouts.len(), 2);
        assert_eq!(inp.segment_layouts[0].range, 0..0);
        let b = take_recorded_image_bounds()[0];
        assert!(b.top() > inp.segment_layouts[0].bounds.bottom());
    });
    cx.simulate_keystrokes("h i space");
    cx.update(|_, cx| {
        assert_eq!(
            input.read(cx).value(),
            format!("hi {INLINE_IMAGE_MARKER}ok")
        );
    });

    // 6. Consecutive pasted images must not leave phantom blank lines above or between images.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.insert_image_bytes(png_bytes.clone(), "image/png", ImageFormat::PNG, window, cx);
            inp.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
        });
        window.draw(cx).clear(cx);
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.segment_layouts.len(), 1);
        assert_eq!(inp.segment_layouts[0].range, 6..6);
        let row_top = view
            .read(cx)
            .row_bounds(composer_row_idx)
            .expect("composer row bounds")
            .top();
        let imgs = take_recorded_image_bounds();
        assert_eq!(imgs.len(), 2);
        assert!((f32::from(imgs[0].top() - row_top) - f32::from(empty_top_offset)).abs() <= 1.0);
        assert!(
            imgs[1].top() - imgs[0].bottom() <= px(8.),
            "consecutive images must only be separated by flex gap, got {:?}",
            imgs[1].top() - imgs[0].bottom()
        );
    });
}

#[gpui::test]
fn test_prompt_input_mouse_selection_does_not_capture_adjacent_inline_images(
    cx: &mut TestAppContext,
) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;
    let png_bytes = make_test_png(320, 180);

    // 1. Text followed by a trailing image ("да так лучше\u{FFFC}"):
    //    dragging right across "так лучше" while drifting down below the text line (into the gap,
    //    alongside the image, or even below the image) must never capture the trailing image.
    let (start_pt, seg_bounds, img_bounds) = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("да так лучше", cx);
            inp.insert_image_bytes(png_bytes.clone(), "image/png", ImageFormat::PNG, window, cx);
            // Place caret inside the text above the image (matching normal editing state with
            // the trailing empty caret slot collapsed).
            inp.core.move_to("да ".len());
            cx.notify();
        });
        window.draw(cx).clear(cx);
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);

        let inp = input.read(cx);
        let seg = inp.segment_layouts[0].clone();
        let line = seg.lines.first().expect("line");
        let lh = inp.effective_line_height();
        let tak_off = "да ".len();
        let p_start = line.position_for_index(tak_off, lh).unwrap_or_default();
        (
            point(
                seg.bounds.left() + p_start.x + px(1.),
                seg.bounds.top() + lh * 0.5,
            ),
            seg.bounds,
            take_recorded_image_bounds()[0],
        )
    });

    // Drag right and slightly down (3px below text bottom into the 6px gap above the image),
    // down along the LEFT side, or anywhere directly OVER the image: must not capture the image
    // until the pointer clears the right edge (or passes below the image).
    cx.simulate_mouse_down(start_pt, MouseButton::Left, Modifiers::default());
    for drag_pt in [
        point(seg_bounds.left() + px(220.), seg_bounds.bottom() + px(3.)),
        point(img_bounds.left() - px(16.), img_bounds.top() + px(20.)),
        point(img_bounds.left() - px(16.), img_bounds.bottom() - px(10.)),
        point(img_bounds.center().x + px(40.), img_bounds.center().y),
        point(img_bounds.right() - px(4.), img_bounds.bottom() - px(10.)),
    ] {
        cx.simulate_mouse_move(drag_pt, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| {
            let inp = input.read(cx);
            assert_eq!(
                &inp.value()[inp.core.selected_range.clone()],
                "так лучше",
                "gap, left-side, or over-image drag at {drag_pt:?} must select only text without capturing trailing image"
            );
        });
    }
    // Dragging down to the RIGHT of the image (at any height, including upper half) or below
    // the image immediately selects text + trailing image; moving back to the gap releases it.
    for drag_pt in [
        point(img_bounds.right() + px(20.), img_bounds.top() + px(8.)),
        point(img_bounds.right() + px(20.), img_bounds.bottom() - px(8.)),
        point(img_bounds.left() - px(16.), img_bounds.bottom() + px(16.)),
    ] {
        cx.simulate_mouse_move(drag_pt, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| {
            let inp = input.read(cx);
            assert_eq!(
                &inp.value()[inp.core.selected_range.clone()],
                format!("так лучше{INLINE_IMAGE_MARKER}"),
                "right-side or below-image drag at {drag_pt:?} must include trailing image"
            );
        });
    }
    cx.simulate_mouse_move(
        point(seg_bounds.left() + px(220.), seg_bounds.bottom() + px(3.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        point(seg_bounds.left() + px(220.), seg_bounds.bottom() + px(3.)),
        MouseButton::Left,
        Modifiers::default(),
    );

    // Pressing Backspace must delete only "так лучше" and keep the attached image intact.
    cx.simulate_keystrokes("backspace");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), format!("да {INLINE_IMAGE_MARKER}"));
        assert_eq!(
            inp.images().len(),
            1,
            "trailing inline image must survive deleting drag-selected text"
        );
    });

    // Double-click at the right edge of the text & triple-click on the text must not capture image.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("да так лучше", cx);
            inp.insert_image_bytes(png_bytes.clone(), "image/png", ImageFormat::PNG, window, cx);
            inp.core.move_to("да ".len());
            cx.notify();
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    let (right_edge_pt, gap_pt, mid_pt) = cx.update(|_, cx| {
        let inp = input.read(cx);
        let seg = &inp.segment_layouts[0];
        let lh = inp.effective_line_height();
        (
            point(seg.bounds.left() + px(240.), seg.bounds.top() + lh * 0.5),
            point(seg.bounds.left() + px(240.), seg.bounds.bottom() + px(2.)),
            point(seg.bounds.left() + px(30.), seg.bounds.top() + lh * 0.5),
        )
    });
    cx.simulate_event(gpui::MouseDownEvent {
        position: right_edge_pt,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(right_edge_pt, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(&inp.value()[inp.core.selected_range.clone()], "лучше");
    });

    cx.simulate_event(gpui::MouseDownEvent {
        position: mid_pt,
        modifiers: Modifiers::default(),
        button: MouseButton::Left,
        click_count: 3,
        first_mouse: false,
    });
    cx.simulate_mouse_up(mid_pt, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            "да так лучше"
        );
    });

    // Plain click in the small gap right below text (above image) lands before the image,
    // and Shift-click there from inside text selects to end of text without capturing the image.
    cx.simulate_mouse_down(start_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(start_pt, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_down(
        gap_pt,
        MouseButton::Left,
        Modifiers {
            shift: true,
            ..Modifiers::default()
        },
    );
    cx.simulate_mouse_up(gap_pt, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(&inp.value()[inp.core.selected_range.clone()], "так лучше");
    });

    // 2. Leading image followed by text ("\u{FFFC}да так лучше"):
    //    dragging right-to-left while drifting up above the text line must never capture image.
    let (lead_end_pt, lead_seg_bounds, lead_img_bounds) = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.insert_image_bytes(png_bytes.clone(), "image/png", ImageFormat::PNG, window, cx);
            inp.insert_text_at_cursor("да так лучше", cx);
        });
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let inp = input.read(cx);
        let seg = inp.segment_layouts[0].clone();
        let lh = inp.effective_line_height();
        (
            point(seg.bounds.left() + px(240.), seg.bounds.top() + lh * 0.5),
            seg.bounds,
            take_recorded_image_bounds()[0],
        )
    });
    cx.simulate_mouse_down(lead_end_pt, MouseButton::Left, Modifiers::default());
    for drag_pt in [
        point(lead_seg_bounds.left(), lead_seg_bounds.top() - px(3.)),
        point(
            lead_img_bounds.right() + px(16.),
            lead_img_bounds.bottom() - px(10.),
        ),
        point(
            lead_img_bounds.right() + px(16.),
            lead_img_bounds.top() + px(10.),
        ),
        point(lead_img_bounds.left() + px(4.), lead_img_bounds.center().y),
    ] {
        cx.simulate_mouse_move(drag_pt, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| {
            let inp = input.read(cx);
            assert_eq!(
                &inp.value()[inp.core.selected_range.clone()],
                "да так лучше",
                "gap, right-side, or over-image upward drag at {drag_pt:?} must not capture leading image"
            );
        });
    }
    // Dragging up to the LEFT of the leading image (at any height) or above it selects it too.
    for drag_pt in [
        point(
            lead_img_bounds.left() - px(16.),
            lead_img_bounds.bottom() - px(10.),
        ),
        point(
            lead_img_bounds.left() - px(16.),
            lead_img_bounds.top() + px(10.),
        ),
        point(
            lead_img_bounds.right() + px(16.),
            lead_img_bounds.top() - px(10.),
        ),
    ] {
        cx.simulate_mouse_move(drag_pt, MouseButton::Left, Modifiers::default());
        cx.update(|_, cx| {
            let inp = input.read(cx);
            assert_eq!(
                &inp.value()[inp.core.selected_range.clone()],
                format!("{INLINE_IMAGE_MARKER}да так лучше"),
                "left-side or above-image drag at {drag_pt:?} must include leading image"
            );
        });
    }
    cx.simulate_mouse_move(
        point(lead_seg_bounds.left(), lead_seg_bounds.top() - px(3.)),
        MouseButton::Left,
        Modifiers::default(),
    );
    cx.simulate_mouse_up(
        lead_seg_bounds.origin,
        MouseButton::Left,
        Modifiers::default(),
    );

    // 3. Text -> Image -> Text ("top line\u{FFFC}bottom line"):
    //    side-aware selection on the image row:
    //    - top-to-bottom on the LEFT of image stays in "top line" (any height)
    //    - top-to-bottom on the RIGHT of image selects the image immediately (any height)
    //    - crossing into "bottom line" selects across the image; moving back left releases it.
    let (top_start, img_left_low, img_right_high, bottom_mid) = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("top line", cx);
            inp.insert_image_bytes(png_bytes, "image/png", ImageFormat::PNG, window, cx);
            inp.insert_text_at_cursor("bottom line", cx);
        });
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);

        let inp = input.read(cx);
        let top_seg = &inp.segment_layouts[0];
        let bot_seg = &inp.segment_layouts[1];
        let img_b = take_recorded_image_bounds()[0];
        let lh = inp.effective_line_height();
        (
            point(
                top_seg.bounds.left() + px(2.),
                top_seg.bounds.top() + lh * 0.5,
            ),
            point(
                (img_b.left() - px(16.)).max(px(4.)),
                img_b.bottom() - px(8.),
            ),
            point(img_b.right() + px(20.), img_b.top() + px(8.)),
            point(
                bot_seg.bounds.left() + px(40.),
                bot_seg.bounds.top() + lh * 0.5,
            ),
        )
    });

    cx.simulate_mouse_down(top_start, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(img_left_low, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            "top line",
            "top-to-bottom drag to the left of image (even near bottom) must not select image"
        );
    });
    cx.simulate_mouse_move(img_right_high, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            format!("top line{INLINE_IMAGE_MARKER}"),
            "top-to-bottom drag to the right of image (even near top) must select image"
        );
    });
    cx.simulate_mouse_move(bottom_mid, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        let sel = &inp.value()[inp.core.selected_range.clone()];
        assert!(
            sel.starts_with("top line") && sel.contains(INLINE_IMAGE_MARKER) && sel.contains("bot"),
            "dragging into bottom text segment must cross image cleanly, got {sel:?}"
        );
    });
    cx.simulate_mouse_move(img_left_low, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            "top line",
            "dragging back to left of image must release image"
        );
    });
    cx.simulate_mouse_up(img_left_low, MouseButton::Left, Modifiers::default());

    // 4. Line-boundary keyboard shortcuts stop at inline image markers before crossing them.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.core.move_to(0);
            cx.notify();
        });
        window.dispatch_action(Box::new(crate::text_input::SelectToLineEnd), cx);
    });
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(&inp.value()[inp.core.selected_range.clone()], "top line");
    });

    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            let end = inp.value().len();
            inp.core.move_to(end);
            cx.notify();
        });
        window.dispatch_action(Box::new(crate::text_input::DeleteToLineStart), cx);
    });
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), format!("top line{INLINE_IMAGE_MARKER}"));
        assert_eq!(inp.images().len(), 1);
    });

    // 5. Dragging right-to-left across an inline image (starting beside its right side) selects
    //    only that image; dragging back right deselects it; Backspace removes only the image.
    let img_b = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("фыва ыфва", cx);
            inp.insert_image_bytes(
                make_test_png(320, 180),
                "image/png",
                ImageFormat::PNG,
                window,
                cx,
            );
            inp.insert_text_at_cursor("фывафыв", cx);
        });
        window.draw(cx).clear(cx);
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()[0]
    });
    let right_of_img = point(img_b.right() + px(28.), img_b.bottom() - px(12.));
    let over_img = point(img_b.center().x - px(4.), img_b.bottom() - px(12.));
    let left_of_img = point(img_b.left() - px(2.), img_b.bottom() - px(12.));
    cx.simulate_mouse_down(right_of_img, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(over_img, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        assert!(
            input.read(cx).core.selected_range.is_empty(),
            "dragging over the middle of image must wait until pointer clears left edge"
        );
    });
    cx.simulate_mouse_move(left_of_img, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            INLINE_IMAGE_MARKER.to_string(),
            "dragging past left edge of image must select only the image"
        );
    });
    // Dragging back right off the image deselects it cleanly.
    cx.simulate_mouse_move(right_of_img, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        assert!(
            input.read(cx).core.selected_range.is_empty(),
            "dragging back to right of image must deselect it"
        );
    });
    // Dragging all the way left past the image and releasing keeps only the image selected.
    cx.simulate_mouse_move(left_of_img, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(left_of_img, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            INLINE_IMAGE_MARKER.to_string()
        );
    });
    cx.simulate_keystrokes("backspace");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "фыва ыфвафывафыв");
        assert!(inp.images().is_empty());
    });

    // 6. Dragging left-to-right across an inline image starting from the composer's left margin
    //    (under the avatar, well outside PromptInput's 6px padding) selects only the image,
    //    both for a middle image and for a leading image at byte 0.
    let mid_img_b = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("фыва ыфва", cx);
            inp.insert_image_bytes(
                make_test_png(320, 180),
                "image/png",
                ImageFormat::PNG,
                window,
                cx,
            );
            inp.insert_text_at_cursor("фывафыв", cx);
        });
        window.draw(cx).clear(cx);
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()[0]
    });
    let far_left_of_img = point(
        (mid_img_b.left() - px(28.)).max(px(4.)),
        mid_img_b.bottom() - px(12.),
    );
    let mid_over = point(mid_img_b.center().x + px(4.), mid_img_b.bottom() - px(12.));
    let far_right_of_img = point(mid_img_b.right() + px(28.), mid_img_b.bottom() - px(12.));
    cx.simulate_mouse_down(far_left_of_img, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(mid_over, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        assert!(
            input.read(cx).core.selected_range.is_empty(),
            "dragging over middle of image left-to-right must wait until pointer clears right edge"
        );
    });
    cx.simulate_mouse_move(far_right_of_img, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            INLINE_IMAGE_MARKER.to_string(),
            "dragging left-to-right past right edge of middle image must select only the image"
        );
    });
    cx.simulate_mouse_move(far_left_of_img, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        assert!(
            input.read(cx).core.selected_range.is_empty(),
            "dragging back left off middle image must deselect it"
        );
    });
    cx.simulate_mouse_move(far_right_of_img, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(far_right_of_img, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            INLINE_IMAGE_MARKER.to_string()
        );
    });

    // Leading image at byte 0: dragging left-to-right from under avatar selects only the image
    // without popping open a blank leading line.
    let lead_img_b = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.insert_image_bytes(
                make_test_png(320, 180),
                "image/png",
                ImageFormat::PNG,
                window,
                cx,
            );
            inp.insert_text_at_cursor("фывафыв", cx);
        });
        window.draw(cx).clear(cx);
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()[0]
    });
    let lead_left = point(
        (lead_img_b.left() - px(28.)).max(px(4.)),
        lead_img_b.bottom() - px(12.),
    );
    let lead_right = point(lead_img_b.right() + px(28.), lead_img_b.bottom() - px(12.));
    cx.simulate_mouse_down(lead_left, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(lead_right, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(lead_right, MouseButton::Left, Modifiers::default());
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            INLINE_IMAGE_MARKER.to_string(),
            "dragging left-to-right across leading image must select only the image"
        );
        assert_eq!(
            inp.segment_layouts.len(),
            1,
            "selecting leading image left-to-right must not pop open a blank leading line"
        );
    });
    cx.simulate_keystrokes("backspace");
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.value(), "фывафыв");
        assert!(inp.images().is_empty());
    });

    // 7. Vertical-only drags across inline images:
    //    (a) Top-to-bottom starting strictly above a leading image selects only the image.
    let top_lead_b = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.insert_image_bytes(
                make_test_png(320, 180),
                "image/png",
                ImageFormat::PNG,
                window,
                cx,
            );
            inp.insert_text_at_cursor("низ", cx);
        });
        window.draw(cx).clear(cx);
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()[0]
    });
    let above_lead = point(top_lead_b.center().x, top_lead_b.top() - px(4.));
    let below_lead_gap = point(top_lead_b.center().x, top_lead_b.bottom() + px(2.));
    cx.simulate_mouse_down(above_lead, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(below_lead_gap, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            INLINE_IMAGE_MARKER.to_string(),
            "top-to-bottom drag across leading image must select only the image"
        );
    });
    cx.simulate_mouse_move(above_lead, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        assert!(
            input.read(cx).core.selected_range.is_empty(),
            "dragging back above leading image must deselect it"
        );
    });
    cx.simulate_mouse_up(above_lead, MouseButton::Left, Modifiers::default());

    //    (b) Bottom-to-top starting below a trailing image selects only the image when crossing
    //        above it (or onto its left side); moving along its right side stays deselected.
    let trail_b = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("верх", cx);
            inp.insert_image_bytes(
                make_test_png(320, 180),
                "image/png",
                ImageFormat::PNG,
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()[0]
    });
    let below_trail_right = point(trail_b.right() + px(24.), trail_b.bottom() + px(14.));
    let trail_right_mid = point(trail_b.right() + px(24.), trail_b.center().y);
    let above_trail_gap = point(trail_b.right() + px(24.), trail_b.top() - px(2.));
    cx.simulate_mouse_down(below_trail_right, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(trail_right_mid, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        assert!(
            input.read(cx).core.selected_range.is_empty(),
            "moving up along the right side of trailing image must not select it yet"
        );
    });
    cx.simulate_mouse_move(above_trail_gap, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(
            &inp.value()[inp.core.selected_range.clone()],
            INLINE_IMAGE_MARKER.to_string(),
            "bottom-to-top drag above trailing image must select only the image"
        );
    });
    cx.simulate_mouse_move(below_trail_right, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        assert!(
            input.read(cx).core.selected_range.is_empty(),
            "dragging back below trailing image must deselect it"
        );
    });
    cx.simulate_mouse_up(below_trail_right, MouseButton::Left, Modifiers::default());

    //    (c) Stacked images ("\u{FFFC}\u{FFFC}"): vertical drag selects one, then both images.
    let stacked = cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.insert_image_bytes(
                make_test_png(240, 120),
                "image/png",
                ImageFormat::PNG,
                window,
                cx,
            );
            inp.insert_image_bytes(
                make_test_png(240, 120),
                "image/png",
                ImageFormat::PNG,
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
        clear_recorded_image_bounds();
        window.draw(cx).clear(cx);
        take_recorded_image_bounds()
    });
    assert_eq!(stacked.len(), 2);
    let below_second = point(stacked[1].center().x, stacked[1].bottom() + px(14.));
    let between_imgs = point(stacked[1].center().x, stacked[1].top() - px(2.));
    let above_first = point(stacked[0].center().x, stacked[0].top() - px(2.));
    cx.simulate_mouse_down(below_second, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_move(between_imgs, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.core.selected_range, 3..6);
    });
    cx.simulate_mouse_move(above_first, MouseButton::Left, Modifiers::default());
    cx.update(|_, cx| {
        let inp = input.read(cx);
        assert_eq!(inp.core.selected_range, 0..6);
    });
    cx.simulate_mouse_up(above_first, MouseButton::Left, Modifiers::default());
}

#[gpui::test]
fn test_prompt_input_inline_file_attachments_drop_remove_undo_and_draft_roundtrip(
    cx: &mut TestAppContext,
) {
    let (_view, input, mut cx) = setup_focused_chat_input(cx);
    let cx = &mut cx;

    let tmp_dir =
        std::env::temp_dir().join(format!("aera_inline_file_ui_test_{}", std::process::id()));
    let sub_dir = tmp_dir.join("src");
    let _ = std::fs::create_dir_all(&sub_dir);
    let rs_path = sub_dir.join("main.rs");
    let md_path = tmp_dir.join("README.md");
    let png_path = tmp_dir.join("shot.png");
    std::fs::write(&rs_path, "fn main() {}\n").expect("write rs");
    std::fs::write(&md_path, "# Hello\n").expect("write md");
    std::fs::write(&png_path, make_test_png(64, 48)).expect("write png");

    // 1. Drag & drop mixed file + directory + image via ExternalPaths.
    let drop_center = cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        input.read(cx).segment_layouts[0].bounds.center()
    });
    cx.simulate_mouse_move(drop_center, None, Modifiers::default());
    cx.simulate_event(FileDropEvent::Entered {
        position: drop_center,
        paths: ExternalPaths(smallvec::smallvec![
            rs_path.clone(),
            sub_dir.clone(),
            png_path.clone()
        ]),
    });
    cx.simulate_event(FileDropEvent::Submit {
        position: drop_center,
    });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let inp = input.read(cx);
        assert_eq!(inp.files().len(), 2);
        assert_eq!(inp.files()[0].path.as_ref(), rs_path.as_path());
        assert!(!inp.files()[0].is_dir);
        assert_eq!(inp.files()[1].path.as_ref(), sub_dir.as_path());
        assert!(inp.files()[1].is_dir);
        assert_eq!(inp.images().len(), 1);
        let parts = inp.parts();
        assert_eq!(parts.len(), 3);
        assert!(matches!(&parts[0], PromptPart::File(f) if f.path.as_ref() == rs_path.as_path()));
        assert!(matches!(&parts[1], PromptPart::File(f) if f.is_dir));
        assert!(matches!(&parts[2], PromptPart::Image(_)));
    });

    // 2. DraggedFileEntry from Files panel inserts a file pill immediately.
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.insert_text_at_cursor(" check this ", cx);
            inp.insert_dragged_file(
                &aera_ui::DraggedFileEntry {
                    full_path: std::sync::Arc::from(md_path.as_path()),
                    name: "README.md".into(),
                    is_dir: false,
                },
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
    });

    // 3. Draft persistence roundtrip preserves interleaved files, images, and text in order.
    let persisted = cx.update(|_, cx| {
        let draft = input
            .read(cx)
            .to_persisted_draft()
            .expect("persisted draft with files and image");
        assert_eq!(draft.files.len(), 3);
        assert_eq!(draft.images.len(), 1);
        draft
    });
    cx.update(|window, cx| {
        input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.restore_persisted_draft(&persisted, cx);
        });
        window.draw(cx).clear(cx);
        let parts = input.read(cx).parts();
        assert_eq!(parts.len(), 5);
        assert!(matches!(&parts[0], PromptPart::File(f) if f.path.as_ref() == rs_path.as_path()));
        assert!(
            matches!(&parts[1], PromptPart::File(f) if f.path.as_ref() == sub_dir.as_path() && f.is_dir)
        );
        assert!(matches!(&parts[2], PromptPart::Image(_)));
        assert!(matches!(&parts[3], PromptPart::Text(t) if t == "check this"));
        assert!(matches!(&parts[4], PromptPart::File(f) if f.path.as_ref() == md_path.as_path()));
    });

    // 4. Backspace deletes trailing file pill, and Cmd+Z restores it.
    cx.simulate_keystrokes("backspace");
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).files().len(), 2);
    });
    cx.simulate_keystrokes(&aera_ui::adapt_test_keystrokes("cmd-z"));
    cx.update(|_, cx| {
        assert_eq!(input.read(cx).files().len(), 3);
        assert_eq!(input.read(cx).files()[2].path.as_ref(), md_path.as_path());
    });

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[gpui::test]
fn test_chat_view_sends_attached_files_with_acp_embedded_context_negotiation(
    cx: &mut TestAppContext,
) {
    use crate::acp_client::{AcpCommand, AcpEvent};
    use agent_client_protocol::v1::schema::{ContentBlock, EmbeddedResourceResource, SessionId};

    cx.update(crate::init);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let tmp_dir =
        std::env::temp_dir().join(format!("aera_chat_file_acp_test_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp_dir);
    let code_path = tmp_dir.join("lib.rs");
    std::fs::write(&code_path, "pub fn answer() -> i32 { 42 }\n").expect("write lib.rs");

    let (cmd_tx, cmd_rx) = async_channel::unbounded::<AcpCommand>();

    // Case A: Agent advertises embedded_context = true -> text file sent as EmbeddedResource,
    // directory sent as ResourceLink.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.acp.is_acp = true;
            v.acp.cmd_tx = Some(cmd_tx.clone());
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("sess-embed"),
                    agent_name: Some("Test ACP".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: true,
                },
                cx,
            );
            v.input_state.update(cx, |inp, cx| {
                inp.insert_text_at_cursor("review ", cx);
                inp.insert_file(code_path.clone(), None, false, cx);
                inp.insert_file(tmp_dir.clone(), None, true, cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    let sent = cmd_rx
        .try_recv()
        .expect("prompt command sent with embedded_context=true");
    match sent {
        AcpCommand::SendPrompt(blocks) => {
            assert_eq!(blocks.len(), 3);
            assert!(matches!(&blocks[0], ContentBlock::Text(t) if t.text == "review"));
            match &blocks[1] {
                ContentBlock::Resource(res) => match &res.resource {
                    EmbeddedResourceResource::TextResourceContents(tc) => {
                        assert_eq!(tc.text, "pub fn answer() -> i32 { 42 }\n");
                        assert!(tc.uri.ends_with("lib.rs"));
                    }
                    other => panic!("expected TextResourceContents, got {other:?}"),
                },
                other => panic!("expected Resource block, got {other:?}"),
            }
            assert!(matches!(&blocks[2], ContentBlock::ResourceLink(l) if l.uri.ends_with('/')));
        }
        other => panic!("expected SendPrompt, got {other:?}"),
    }

    // Sent user turn in chat model contains a merged BlockKind::Files block with both pills.
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let v = view.read(cx);
        let files_block = v
            .model
            .items
            .iter()
            .find_map(|item| item.as_files())
            .expect("user Files block rendered in chat model");
        assert_eq!(files_block.files.len(), 2);
        assert_eq!(files_block.files[0].name, "lib.rs");
        assert!(files_block.files[1].is_dir);
    });

    // Case B: Agent advertises embedded_context = false -> text file sent as ResourceLink.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.handle_acp_event(
                AcpEvent::TurnFinished {
                    stop_reason: "EndTurn".to_string(),
                },
                cx,
            );
            v.handle_acp_event(
                AcpEvent::Connected {
                    session_id: SessionId::new("sess-embed"),
                    agent_name: Some("Test ACP".to_string()),
                    config_options: Vec::new(),
                    supports_embedded_context: false,
                },
                cx,
            );
            v.input_state.update(cx, |inp, cx| {
                inp.insert_file(code_path.clone(), None, false, cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();

    let sent_link = cmd_rx
        .try_recv()
        .expect("prompt command sent with embedded_context=false");
    match sent_link {
        AcpCommand::SendPrompt(blocks) => {
            assert_eq!(blocks.len(), 1);
            match &blocks[0] {
                ContentBlock::ResourceLink(link) => {
                    assert_eq!(link.name, "lib.rs");
                    assert!(link.uri.ends_with("lib.rs"));
                }
                other => panic!("expected ResourceLink fallback, got {other:?}"),
            }
        }
        other => panic!("expected SendPrompt, got {other:?}"),
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[gpui::test]
fn test_clicking_video_file_attachment_pills_opens_from_composer_queue_and_sent_messages(
    cx: &mut TestAppContext,
) {
    use std::cell::RefCell;
    use std::rc::Rc;

    use crate::chat_view::OpenFileRequested;

    cx.update(crate::init);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let tmp_dir = std::env::temp_dir().join(format!(
        "aera_video_att_click_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    let sub_dir = tmp_dir.join("clips");
    std::fs::create_dir_all(&sub_dir).expect("create test dirs");
    let sent_video = tmp_dir.join("sent_demo.mp4");
    let queued_video = tmp_dir.join("queued_demo.mov");
    let draft_video = tmp_dir.join("draft_demo.mp4");
    std::fs::write(&sent_video, b"fake mp4").expect("write sent video");
    std::fs::write(&queued_video, b"fake mov").expect("write queued video");
    std::fs::write(&draft_video, b"fake draft mp4").expect("write draft video");

    let opened: Rc<RefCell<Vec<OpenFileRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let opened_cb = Rc::clone(&opened);
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &OpenFileRequested, _| {
            opened_cb.borrow_mut().push(ev.clone());
        })
        .detach();
        window.activate_window();
        window.draw(cx).clear(cx);
    });

    // 1. Send a user message with a video attachment + directory attachment (enters streaming).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.insert_file(sent_video.clone(), None, false, cx);
                inp.insert_file(sub_dir.clone(), None, true, cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 2. Queue a follow-up message with a quote + video attachment while streaming so the
    //    queued card renders its read-only preview (`QueuedPreviewBlock::Files`).
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.set_value("> quoted line\n", cx);
                inp.insert_file(queued_video.clone(), None, false, cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // 3. Attach a video in the composer draft as well.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.insert_file(draft_video.clone(), None, false, cx);
            });
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    let left_click = |cx: &mut gpui::VisualTestContext, pt: gpui::Point<gpui::Pixels>| {
        cx.simulate_mouse_down(pt, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(pt, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };

    // Sent message: clicking video pill opens it; clicking directory pill does not.
    let sent_video_pt = cx
        .debug_bounds("chat-file-pill-0")
        .expect("sent video pill bounds")
        .center();
    left_click(cx, sent_video_pt);
    assert_eq!(
        *opened.borrow(),
        vec![OpenFileRequested {
            path: sent_video.to_string_lossy().into_owned(),
            line: None,
        }]
    );

    let sent_dir_pt = cx
        .debug_bounds("chat-file-pill-1")
        .expect("sent dir pill bounds")
        .center();
    left_click(cx, sent_dir_pt);
    assert_eq!(opened.borrow().len(), 1);

    // Queued message preview: clicking video pill opens it without switching to edit mode.
    let queued_video_pt = cx
        .debug_bounds("queued-file-pill-0")
        .expect("queued video pill bounds")
        .center();
    left_click(cx, queued_video_pt);
    assert_eq!(
        *opened.borrow(),
        vec![
            OpenFileRequested {
                path: sent_video.to_string_lossy().into_owned(),
                line: None,
            },
            OpenFileRequested {
                path: queued_video.to_string_lossy().into_owned(),
                line: None,
            },
        ]
    );
    assert!(
        cx.update(|window, cx| {
            let queued_input = &view.read(cx).queue.queued_prompts[0].input;
            !queued_input.focus_handle(cx).is_focused(window)
        }),
        "clicking queued video pill should not focus queued prompt editor"
    );

    // Composer: clicking video pill body opens it; clicking its `×` button removes without opening.
    let draft_pill_bounds = cx
        .debug_bounds("prompt-file-pill")
        .expect("composer video pill bounds");
    let draft_pill_body = gpui::point(
        draft_pill_bounds.origin.x + px(14.),
        draft_pill_bounds.center().y,
    );
    left_click(cx, draft_pill_body);
    assert_eq!(
        *opened.borrow(),
        vec![
            OpenFileRequested {
                path: sent_video.to_string_lossy().into_owned(),
                line: None,
            },
            OpenFileRequested {
                path: queued_video.to_string_lossy().into_owned(),
                line: None,
            },
            OpenFileRequested {
                path: draft_video.to_string_lossy().into_owned(),
                line: None,
            },
        ]
    );

    let rm_pt = cx
        .debug_bounds("prompt-file-rm")
        .expect("composer video remove button bounds")
        .center();
    left_click(cx, rm_pt);
    assert_eq!(
        opened.borrow().len(),
        3,
        "clicking remove button must not emit OpenFileRequested"
    );
    assert!(
        cx.update(|_, cx| view.read(cx).input_state.read(cx).files().is_empty()),
        "clicking remove button must remove the video attachment"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[gpui::test]
fn inline_video_cards_render_play_scrub_expand_and_fallback_when_backend_registered(
    cx: &mut TestAppContext,
) {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use gpui::{AnyElement, IntoElement as _, Styled as _, div, rgb};

    use crate::chat_view::OpenFileRequested;
    use crate::{
        InlineVideoBackend, InlineVideoPlayer, InlineVideoPlayerStatus, InlineVideoProbeResult,
        InlineVideoSnapshot, pause_active_inline_video, set_inline_video_backend,
    };

    #[derive(Debug)]
    struct MockVideoPlayer {
        duration_secs: f64,
        current_secs: f64,
        playing: bool,
        muted: bool,
    }

    impl InlineVideoPlayer for MockVideoPlayer {
        fn poll(&mut self) -> InlineVideoSnapshot {
            if self.playing {
                self.current_secs = (self.current_secs + 0.25).min(self.duration_secs);
            }
            InlineVideoSnapshot {
                status: InlineVideoPlayerStatus::Ready,
                current_secs: self.current_secs,
                duration_secs: self.duration_secs,
                is_playing: self.playing,
                frame_updated: true,
            }
        }

        fn render_frame(&self) -> Option<AnyElement> {
            Some(div().size_full().bg(rgb(0x112233)).into_any_element())
        }

        fn is_playing(&self) -> bool {
            self.playing
        }

        fn is_muted(&self) -> bool {
            self.muted
        }

        fn play(&mut self) {
            self.playing = true;
        }

        fn pause(&mut self) {
            self.playing = false;
        }

        fn toggle_muted(&mut self) {
            self.muted = !self.muted;
        }

        fn seek_to_seconds(&mut self, seconds: f64, _exact: bool) {
            self.current_secs = seconds.clamp(0.0, self.duration_secs);
        }
    }

    #[derive(Debug)]
    struct MockVideoBackend {
        playable_paths: Mutex<Vec<PathBuf>>,
    }

    impl InlineVideoBackend for MockVideoBackend {
        fn probe(&self, path: &Path) -> Option<InlineVideoProbeResult> {
            let ok = self
                .playable_paths
                .lock()
                .expect("lock")
                .iter()
                .any(|p| p == path);
            if !ok {
                return None;
            }
            // 4x2 BGRA8 solid frame.
            let poster_bgra = vec![255u8; 4 * 2 * 4];
            Some(InlineVideoProbeResult {
                natural_width: 1920,
                natural_height: 1080,
                duration_secs: 12.0,
                poster_width: 4,
                poster_height: 2,
                poster_bgra,
            })
        }

        fn open_player(&self, path: &Path, autoplay: bool) -> Option<Box<dyn InlineVideoPlayer>> {
            let ok = self
                .playable_paths
                .lock()
                .expect("lock")
                .iter()
                .any(|p| p == path);
            ok.then(|| {
                Box::new(MockVideoPlayer {
                    duration_secs: 12.0,
                    current_secs: 0.0,
                    playing: autoplay,
                    muted: false,
                }) as Box<dyn InlineVideoPlayer>
            })
        }
    }

    let tmp_dir = std::env::temp_dir().join(format!(
        "aera_inline_video_ui_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).expect("create test dir");
    let sent_mov = tmp_dir.join("sent_clip.mov");
    let queued_mp4 = tmp_dir.join("queued_clip.mp4");
    let draft_mov = tmp_dir.join("draft_clip.mov");
    let corrupt_mov = tmp_dir.join("corrupt.mov");
    let webm_clip = tmp_dir.join("clip.webm");
    for p in [&sent_mov, &queued_mp4, &draft_mov, &corrupt_mov, &webm_clip] {
        std::fs::write(p, b"test-video-bytes").expect("write video stub");
    }

    let backend = Arc::new(MockVideoBackend {
        playable_paths: Mutex::new(vec![
            sent_mov.clone(),
            queued_mp4.clone(),
            draft_mov.clone(),
        ]),
    });

    cx.update(|cx| {
        crate::init(cx);
        set_inline_video_backend(backend, cx);
    });
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let opened: Rc<RefCell<Vec<OpenFileRequested>>> = Rc::new(RefCell::new(Vec::new()));
    let opened_cb = Rc::clone(&opened);
    cx.update(|window, cx| {
        cx.subscribe(&view, move |_, ev: &OpenFileRequested, _| {
            opened_cb.borrow_mut().push(ev.clone());
        })
        .detach();
        window.activate_window();
        window.draw(cx).clear(cx);
    });

    let left_click = |cx: &mut gpui::VisualTestContext, pt: gpui::Point<gpui::Pixels>| {
        cx.simulate_mouse_down(pt, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(pt, MouseButton::Left, Modifiers::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
    };

    // 1. Send a playable video message, queue another playable video, and attach a playable video
    //    in the composer.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.insert_file(sent_mov.clone(), None, false, cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.set_value("> queued quote\n", cx);
                inp.insert_file(queued_mp4.clone(), None, false, cx);
            });
            v.submit_input(cx);
        });
        window.draw(cx).clear(cx);
    });
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.insert_file(draft_mov.clone(), None, false, cx);
            });
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });

    // All three surfaces should render inline video cards with play buttons and scrubbers.
    assert!(cx.debug_bounds("chat-video").is_some(), "sent video card");
    assert!(
        cx.debug_bounds("chat-video-play").is_some(),
        "sent center play button"
    );
    assert!(
        cx.debug_bounds("chat-video-scrubber").is_some(),
        "sent timeline scrubber"
    );
    assert!(
        cx.debug_bounds("queued-video").is_some(),
        "queued video card"
    );
    assert!(
        cx.debug_bounds("prompt-video").is_some(),
        "composer video card"
    );

    // Clicking the composer center play button starts playback and hides the center play overlay.
    let prompt_play_pt = cx
        .debug_bounds("prompt-video-play")
        .expect("composer play btn")
        .center();
    left_click(cx, prompt_play_pt);
    assert!(
        cx.debug_bounds("prompt-video-play").is_none(),
        "center play button should hide while playing"
    );

    // Starting playback on the sent video automatically pauses the composer video.
    let sent_play_pt = cx
        .debug_bounds("chat-video-play")
        .expect("sent play btn")
        .center();
    left_click(cx, sent_play_pt);
    assert!(
        cx.debug_bounds("chat-video-play").is_none(),
        "sent video should now be playing"
    );
    assert!(
        cx.debug_bounds("prompt-video-play").is_some(),
        "composer video should have been paused when sent video started"
    );

    // Global pause helper (used when opening fullscreen viewer) pauses the active inline video.
    cx.update(|window, cx| {
        pause_active_inline_video(cx);
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("chat-video-play").is_some(),
        "pause_active_inline_video should pause active sent video"
    );

    // Clicking halfway across the composer timeline scrubber seeks to ~6.0s of the 12.0s clip.
    let scrubber_bounds = cx
        .debug_bounds("prompt-video-scrubber")
        .expect("composer scrubber bounds");
    let mid_scrubber = gpui::point(
        scrubber_bounds.origin.x + scrubber_bounds.size.width * 0.5,
        scrubber_bounds.center().y,
    );
    left_click(cx, mid_scrubber);
    let (cur_secs, dur_secs, is_ready) = cx.update(|_, cx| {
        let inp = view.read(cx).input_state.read(cx);
        let video_ent = inp
            .test_first_inline_video()
            .expect("composer inline video entity");
        let v = video_ent.read(cx);
        (
            v.test_current_secs(),
            v.test_duration_secs(),
            v.test_is_ready(),
        )
    });
    assert!(is_ready, "composer video should be ready");
    assert!((dur_secs - 12.0).abs() < 1e-3);
    assert!(
        (cur_secs - 6.0).abs() < 0.75,
        "expected seek near 6.0s, got {cur_secs}"
    );

    // Clicking expand button emits OpenFileRequested for the composer video.
    let expand_pt = cx
        .debug_bounds("prompt-video-expand")
        .expect("composer expand btn")
        .center();
    left_click(cx, expand_pt);
    assert_eq!(
        *opened.borrow(),
        vec![OpenFileRequested {
            path: draft_mov.to_string_lossy().into_owned(),
            line: None,
        }]
    );

    // Zoom pill `+` / `−` / `%` works on both sent chat videos and composer videos.
    let base_chat_bounds = cx
        .debug_bounds("chat-video")
        .expect("sent video base bounds");
    let chat_zoom_in_pt = cx
        .debug_bounds("chat-video-zoom-in")
        .expect("sent video zoom-in btn")
        .center();
    left_click(cx, chat_zoom_in_pt);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let zoomed_chat_bounds = cx
        .debug_bounds("chat-video")
        .expect("sent video zoomed bounds");
    assert!(
        zoomed_chat_bounds.size.width > base_chat_bounds.size.width + px(10.),
        "sent inline video should grow after clicking zoom-in: {:?} -> {:?}",
        base_chat_bounds.size,
        zoomed_chat_bounds.size
    );
    let chat_zoom_reset_pt = cx
        .debug_bounds("chat-video-zoom-reset")
        .expect("sent video zoom-reset btn")
        .center();
    left_click(cx, chat_zoom_reset_pt);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let reset_chat_bounds = cx
        .debug_bounds("chat-video")
        .expect("sent video reset bounds");
    assert!(
        (f32::from(reset_chat_bounds.size.width) - f32::from(base_chat_bounds.size.width)).abs()
            < 2.0,
        "sent inline video should return to base size after reset"
    );

    // Composer inline video zoom-in grows bounds and updates persisted file zoom.
    let base_prompt_bounds = cx
        .debug_bounds("prompt-video")
        .expect("composer video base bounds");
    let prompt_zoom_in_pt = cx
        .debug_bounds("prompt-video-zoom-in")
        .expect("composer video zoom-in btn")
        .center();
    left_click(cx, prompt_zoom_in_pt);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let zoomed_prompt_bounds = cx
        .debug_bounds("prompt-video")
        .expect("composer video zoomed bounds");
    assert!(
        zoomed_prompt_bounds.size.width > base_prompt_bounds.size.width + px(10.),
        "composer inline video should grow after zoom-in: {:?} -> {:?}",
        base_prompt_bounds.size,
        zoomed_prompt_bounds.size
    );
    let saved_zoom = cx.update(|_, cx| {
        view.read(cx)
            .input_state
            .read(cx)
            .to_persisted_draft()
            .and_then(|d| d.files.first().and_then(|f| f.zoom))
    });
    assert!(
        saved_zoom.is_some_and(|z| z > 1.1),
        "composer draft should persist zoomed video scale, got {saved_zoom:?}"
    );

    // Clicking `×` removes the composer video without emitting another OpenFileRequested.
    let rm_pt = cx
        .debug_bounds("prompt-file-rm")
        .expect("composer video remove btn")
        .center();
    left_click(cx, rm_pt);
    assert_eq!(opened.borrow().len(), 1);
    assert!(cx.update(|_, cx| view.read(cx).input_state.read(cx).files().is_empty()));

    // Corrupt `.mov` (probe returns None) and `.webm` (non-native macOS) both fall back to pills.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.insert_file(corrupt_mov.clone(), None, false, cx);
                inp.insert_file(webm_clip.clone(), None, false, cx);
            });
        });
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
    });
    assert!(
        cx.debug_bounds("prompt-video").is_none(),
        "corrupt/non-native videos must fall back to file pills"
    );
    assert!(
        cx.debug_bounds("prompt-file-pill").is_some(),
        "fallback file pills should be rendered"
    );

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

#[gpui::test]
fn drop_focuses_prompt_input_with_cursor_after_inserted_attachment(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let (view, mut cx) = cx.add_window_view(ChatView::new);
    let cx = &mut cx;

    let tmp_dir = std::env::temp_dir().join(format!(
        "aera_drop_focus_test_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&tmp_dir).expect("create test dir");
    let rs_path = tmp_dir.join("note.rs");
    let md_path = tmp_dir.join("guide.md");
    std::fs::write(&rs_path, "fn main() {}\n").expect("write rs");
    std::fs::write(&md_path, "# guide\n").expect("write md");

    // Start with cursor in the middle of existing text, then move focus away to ChatView.
    let drop_pos = cx.update(|window, cx| {
        window.activate_window();
        view.update(cx, |v, cx| {
            v.input_state.update(cx, |inp, cx| {
                inp.set_value("hello world", cx);
                inp.core.selected_range = 6..6;
            });
            let chat_focus = v.focus_handle.clone();
            window.focus(&chat_focus, cx);
        });
        window.draw(cx).clear(cx);
        window.draw(cx).clear(cx);
        let input_focused = view
            .read(cx)
            .input_state
            .focus_handle(cx)
            .is_focused(window);
        assert!(
            !input_focused,
            "prompt input should start unfocused before drop"
        );
        view.read(cx).input_state.read(cx).segment_layouts[0]
            .bounds
            .center()
    });

    // 1. ExternalPaths drop focuses the input and leaves caret right after the inserted pill.
    cx.simulate_mouse_move(drop_pos, None, Modifiers::default());
    cx.simulate_event(FileDropEvent::Entered {
        position: drop_pos,
        paths: ExternalPaths(smallvec::smallvec![rs_path.clone()]),
    });
    cx.simulate_event(FileDropEvent::Submit { position: drop_pos });
    cx.run_until_parked();

    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let input = view.read(cx).input_state.clone();
        assert!(
            input.focus_handle(cx).is_focused(window),
            "ExternalPaths drop should focus prompt input"
        );
        let expected_cursor = "hello ".len() + crate::inline_image::INLINE_IMAGE_MARKER.len_utf8();
        assert_eq!(
            input.read(cx).core.selected_range,
            expected_cursor..expected_cursor,
            "cursor should sit right after the dropped file marker"
        );
    });
    cx.simulate_input("!");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let expected = format!("hello {}!world", crate::inline_image::INLINE_IMAGE_MARKER);
        assert_eq!(
            view.read(cx).input_state.read(cx).core.content.as_ref(),
            expected
        );
    });

    // 2. DraggedFileEntry drop from outside focuses input and places caret after the inserted pill.
    cx.update(|window, cx| {
        view.update(cx, |v, cx| {
            let chat_focus = v.focus_handle.clone();
            window.focus(&chat_focus, cx);
        });
        window.draw(cx).clear(cx);
        assert!(
            !view
                .read(cx)
                .input_state
                .focus_handle(cx)
                .is_focused(window),
            "prompt input should be unfocused before DraggedFileEntry drop"
        );
        let input = view.read(cx).input_state.clone();
        input.update(cx, |inp, cx| {
            inp.insert_dragged_file(
                &aera_ui::DraggedFileEntry {
                    full_path: std::sync::Arc::from(md_path.as_path()),
                    name: "guide.md".into(),
                    is_dir: false,
                },
                window,
                cx,
            );
        });
        window.draw(cx).clear(cx);
        assert!(
            view.read(cx)
                .input_state
                .focus_handle(cx)
                .is_focused(window),
            "DraggedFileEntry drop should focus prompt input"
        );
    });
    cx.simulate_input("?");
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let marker = crate::inline_image::INLINE_IMAGE_MARKER;
        let expected = format!("hello {marker}!{marker}?world");
        assert_eq!(
            view.read(cx).input_state.read(cx).core.content.as_ref(),
            expected
        );
    });

    let _ = std::fs::remove_dir_all(&tmp_dir);
}
