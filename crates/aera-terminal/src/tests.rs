//! Unit tests for `aera-terminal` core logic (screen, ANSI parser, completion).

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use crate::ansi::{AnsiOutputParser, BlockLine};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use crate::block_element::{
    BODY_PAD_BOTTOM, BODY_PAD_TOP, BORDER_HEIGHT, HEADER_HEIGHT, LINE_HEIGHT,
    TerminalInlineQuoteBlock, TerminalInlineQuoteSlot, TerminalPoint, TerminalQuoteHighlightRange,
    TerminalScrollState, TerminalSelection, TerminalShapeCache, compute_block_ranges_with_slots,
    line_idx_for_body_y, line_y_offset_in_block, slot_y_offset_in_block, word_range_at,
};
use crate::block_session::{
    BlockStatus, BlockTerminalSession, MAX_BLOCK_LINES, MAX_COMMAND_HISTORY, MAX_TERMINAL_BLOCKS,
    TerminalBlock, Utf8ChunkDecoder,
};
use crate::block_view::BlockViewState;
use crate::color::TerminalColor;
use crate::color::TerminalTheme;
use crate::completion::{
    CompletionKind, MatchRank, complete, complete_at, match_rank, native_matches_to_result,
    parse_completion_context,
};
use crate::panel::{TerminalPanel, TerminalPanelEvent};
use crate::pty::PtyEvent;
use crate::screen::{MouseFormat, TerminalScreen};
use crate::shell::{MAX_NATIVE_COMPLETION_ITEMS, Osc9280Parser, ShellKind};
use crate::vt_input::{TermMouseButton, TermMouseEventType, encode_key_event, encode_mouse_event};
use gpui::{
    AppContext as _, IntoElement as _, KeyDownEvent, Keystroke, Modifiers, TestAppContext, div,
};
use vte::Parser;

#[test]
fn screen_prints_and_wraps() {
    let mut screen = TerminalScreen::new(5, 3);
    let mut parser = Parser::new();
    parser.advance(&mut screen, b"abcdef");
    assert_eq!(screen.lines[0].plain_text(), "abcde");
    assert_eq!(screen.lines[1].plain_text(), "f");
    assert_eq!(screen.cursor_x, 1);
    assert_eq!(screen.cursor_y, 1);
}

#[test]
fn screen_alternate_buffer_preserves_primary() {
    let mut screen = TerminalScreen::new(10, 4);
    let mut parser = Parser::new();
    parser.advance(&mut screen, b"hello");
    assert!(!screen.is_alternate_buffer);

    parser.advance(&mut screen, b"\x1b[?1049h\x1b[2Jvim");
    assert!(screen.is_alternate_buffer);
    assert_eq!(screen.lines[0].plain_text(), "vim");

    parser.advance(&mut screen, b"\x1b[?1049l");
    assert!(!screen.is_alternate_buffer);
    assert_eq!(screen.lines[0].plain_text(), "hello");
}

#[test]
fn ansi_parser_handles_sgr_and_cr() {
    let mut parser = AnsiOutputParser::new();
    parser.push_str("\x1b[32mok\x1b[0m\n50%\r100%\n");
    let lines = parser.snapshot_lines();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].raw_text, "ok");
    assert_eq!(lines[0].spans[0].fg, TerminalColor::Indexed(2));
    assert_eq!(lines[1].raw_text, "100%");
}

#[test]
fn completion_suggests_commands_and_subcommands() {
    let (items, from) = complete("ca", Path::new("."), &[]);
    assert_eq!(from, 0);
    assert!(
        items
            .iter()
            .any(|i| i.label == "cargo" && i.kind == CompletionKind::Command)
    );

    let (subs, sub_from) = complete("git st", Path::new("."), &[]);
    assert_eq!(sub_from, 4);
    assert!(
        subs.iter()
            .any(|i| i.label == "status" && i.kind == CompletionKind::Subcommand)
    );

    // Multi-byte Unicode whitespace (NBSP is 2 bytes in UTF-8) must not panic.
    let (nbsp_subs, nbsp_from) = complete("git\u{00A0}st", Path::new("."), &[]);
    assert_eq!(nbsp_from, 5);
    assert!(
        nbsp_subs
            .iter()
            .any(|i| i.label == "status" && i.kind == CompletionKind::Subcommand)
    );
}

#[test]
fn ansi_sync_into_matches_snapshot_incrementally() {
    let mut sync_parser = AnsiOutputParser::new();
    let mut snap_parser = AnsiOutputParser::new();
    let mut lines: Vec<BlockLine> = Vec::new();

    let chunks = [
        "\x1b[32mline 1\x1b[0m\nprog",
        "ress 10%\rprogress 50%",
        "\rprogress 100%\nline 3",
        "\n",
    ];
    for chunk in chunks {
        sync_parser.push_str(chunk);
        sync_parser.sync_into(&mut lines);

        snap_parser.push_str(chunk);
        assert_eq!(lines, snap_parser.snapshot_lines());
    }
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0].raw_text, "line 1");
    assert_eq!(lines[1].raw_text, "progress 100%");
    assert_eq!(lines[2].raw_text, "line 3");
}

#[test]
fn utf8_chunk_decoder_preserves_split_multibyte_chars() {
    let sample = "Привет ├─ 🚀 мир!";
    let bytes = sample.as_bytes();
    let mut decoder = Utf8ChunkDecoder::default();
    let mut decoded = String::new();

    // Feed 1 byte at a time so every 2-, 3-, and 4-byte UTF-8 char is split across chunks.
    for b in bytes {
        decoded.push_str(&decoder.push_bytes(&[*b]));
    }
    assert_eq!(decoded, sample);
    assert!(!decoded.contains('\u{FFFD}'));
}

#[test]
fn scroll_state_sticky_bottom_and_reset() {
    let mut state = TerminalScrollState::default();
    assert!(state.stick_to_bottom);

    state.scroll_to_bottom_if_sticky();
    assert!(state.scroll_to_bottom_pending);

    // Simulate user scrolling up: sticky flag turns off and pending is cleared.
    state.scroll_to_bottom_pending = false;
    state.stick_to_bottom = false;
    state.max_line_width = 920.0;
    state.current_scroll_y = 120.0;
    state.selection = Some(TerminalSelection::caret(TerminalPoint::new(0, 0, 1)));

    state.scroll_to_bottom_if_sticky();
    assert!(!state.scroll_to_bottom_pending);

    // Clearing terminal resets scroll offsets, max_line_width, and selection.
    state.reset_scroll();
    assert_eq!(state.max_line_width, 0.0);
    assert_eq!(state.current_scroll_y, 0.0);
    assert!(state.stick_to_bottom);
    assert!(state.selection.is_none());
}

#[test]
fn terminal_selection_extracts_single_and_multi_block_text() {
    let make_block = |id: u64, lines: &[&str]| TerminalBlock {
        id,
        command: "echo".into(),
        working_directory: PathBuf::from("."),
        git_branch: None,
        start_time: Instant::now(),
        end_time: None,
        exit_code: Some(0),
        status: BlockStatus::Success,
        lines: lines
            .iter()
            .map(|s| BlockLine::from_plain(*s))
            .collect::<VecDeque<_>>(),
        version: 0,
        is_collapsed: false,
        is_alternate_buffer: false,
    };

    let blocks = vec![
        make_block(1, &["alpha beta", "gamma delta"]),
        make_block(2, &["привет мир", "last line"]),
    ];

    let mut state = TerminalScrollState::default();
    // Reversed cross-block selection from block 1 line 0 ("мир") up to block 0 line 1 ("delta").
    let start_cyr = "привет ".len();
    state.selection = Some(TerminalSelection {
        anchor: TerminalPoint::new(1, 0, start_cyr + "мир".len()),
        head: TerminalPoint::new(0, 1, "gamma ".len()),
    });

    let extracted = state.selected_text(&blocks);
    assert_eq!(extracted.as_deref(), Some("delta\nпривет мир"));
}

#[test]
fn block_session_streams_output_and_handles_split_markers() {
    let mut session = BlockTerminalSession::new_headless(PathBuf::from("."));
    let (start_marker, prompt_marker) = {
        let (s, p) = session.markers();
        (s.to_owned(), p.to_owned())
    };

    // Initial shell ready prompt
    session.handle_pty_event(PtyEvent::Output(
        format!("{prompt_marker}:0:/tmp\n").into_bytes(),
    ));
    assert_eq!(session.current_directory, PathBuf::from("/tmp"));

    // Run first command
    session.execute("echo hi");
    assert_eq!(session.blocks.len(), 1);
    assert_eq!(session.command_history, vec!["echo hi"]);

    // Split start_marker + output + prompt_marker across chunks
    let payload = format!("{start_marker}\nhi there\n{prompt_marker}:0:/tmp\n");
    let mid = start_marker.len() / 2;
    session.handle_pty_event(PtyEvent::Output(payload.as_bytes()[..mid].to_vec()));
    session.handle_pty_event(PtyEvent::Output(payload.as_bytes()[mid..].to_vec()));

    assert_eq!(session.blocks[0].status, BlockStatus::Success);
    assert_eq!(session.blocks[0].exit_code, Some(0));
    assert_eq!(session.blocks[0].plain_output(), "hi there");

    // Second command finishes with exit code 1
    session.execute("false");
    assert_eq!(session.blocks.len(), 2);
    assert_eq!(session.command_history, vec!["echo hi", "false"]);
    let payload2 = format!("{start_marker}\nerr\n{prompt_marker}:1:/tmp\n");
    session.handle_pty_event(PtyEvent::Output(payload2.into_bytes()));
    assert_eq!(session.blocks[1].status, BlockStatus::Failure);
    assert_eq!(session.blocks[1].exit_code, Some(1));
    assert_eq!(session.blocks[1].plain_output(), "err");

    session.clear();
    assert!(session.blocks.is_empty());
}

#[test]
fn ansi_parser_handles_256_and_truecolor_sgr() {
    let mut parser = AnsiOutputParser::new();
    parser.push_str("\x1b[1;3;4;38;5;196;48;5;21mX\x1b[38;2;10;20;30;48;2;40;50;60mY\x1b[0mZ\n");
    let lines = parser.snapshot_lines();
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0].raw_text, "XYZ");
    assert_eq!(lines[0].spans.len(), 3);

    let s0 = &lines[0].spans[0];
    assert_eq!(&lines[0].raw_text[s0.range()], "X");
    assert!(s0.bold() && s0.italic() && s0.underline());
    assert_eq!(s0.fg, TerminalColor::Indexed(196));
    assert_eq!(s0.bg, TerminalColor::Indexed(21));

    let s1 = &lines[0].spans[1];
    assert_eq!(&lines[0].raw_text[s1.range()], "Y");
    assert_eq!(s1.fg, TerminalColor::Rgb(10, 20, 30));
    assert_eq!(s1.bg, TerminalColor::Rgb(40, 50, 60));

    let s2 = &lines[0].spans[2];
    assert_eq!(&lines[0].raw_text[s2.range()], "Z");
    assert!(!s2.bold() && !s2.italic() && !s2.underline());
    assert_eq!(s2.fg, TerminalColor::Default);
    assert_eq!(s2.bg, TerminalColor::Default);
}

#[test]
fn terminal_screen_scrolling_erase_and_resize() {
    let mut screen = TerminalScreen::new(8, 3);
    let mut parser = Parser::new();
    parser.advance(&mut screen, b"l1\r\nl2\r\nl3\r\nl4");
    assert_eq!(screen.scrollback.len(), 1);
    assert_eq!(screen.scrollback[0].plain_text(), "l1");
    assert_eq!(screen.lines[0].plain_text(), "l2");
    assert_eq!(screen.lines[1].plain_text(), "l3");
    assert_eq!(screen.lines[2].plain_text(), "l4");

    // Move to row 2, col 2 and erase to end of line
    parser.advance(&mut screen, b"\x1b[2;2H\x1b[K");
    assert_eq!(screen.lines[1].plain_text(), "l");

    screen.resize(12, 5);
    assert_eq!(screen.cols, 12);
    assert_eq!(screen.rows, 5);
    assert_eq!(screen.lines.len(), 5);

    // Oversized scroll counts must clamp to the scroll region height.
    parser.advance(&mut screen, b"\x1b[65535S\x1b[65535T");
    assert_eq!(screen.lines.len(), 5);
    assert!(screen.scrollback.len() <= 6);
}

#[test]
fn completion_covers_history_and_filesystem_paths() {
    let history = vec!["cargo check".to_owned(), "cargo test -p aera".to_owned()];
    let (items, from) = complete("carg", Path::new("."), &history);
    assert_eq!(from, 0);
    assert!(
        items
            .iter()
            .any(|i| i.label == "cargo test -p aera" && i.kind == CompletionKind::History)
    );

    let (path_items, path_from) = complete("ls src/", Path::new("."), &[]);
    assert_eq!(path_from, 3);
    assert_ne!(path_items, [] as [crate::completion::CompletionItem; 0]);
}

#[test]
fn interactive_key_and_mouse_encoding() {
    let ev_up = KeyDownEvent {
        keystroke: Keystroke::parse("up").expect("valid keystroke"),
        is_held: false,
        prefer_character_input: false,
    };
    assert_eq!(
        encode_key_event(&ev_up, false).as_deref(),
        Some(b"\x1b[A".as_slice())
    );
    assert_eq!(
        encode_key_event(&ev_up, true).as_deref(),
        Some(b"\x1bOA".as_slice())
    );

    let ev_ctrl_c = KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers {
                control: true,
                ..Default::default()
            },
            key: "c".to_owned(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    };
    assert_eq!(
        encode_key_event(&ev_ctrl_c, false).as_deref(),
        Some(b"\x03".as_slice())
    );

    let ev_alt_bs = KeyDownEvent {
        keystroke: Keystroke {
            modifiers: Modifiers {
                alt: true,
                ..Default::default()
            },
            key: "backspace".to_owned(),
            key_char: None,
        },
        is_held: false,
        prefer_character_input: false,
    };
    assert_eq!(
        encode_key_event(&ev_alt_bs, false).as_deref(),
        Some(b"\x1b\x7f".as_slice())
    );

    #[cfg(target_os = "macos")]
    {
        let ev_cmd_bs = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    platform: true,
                    ..Default::default()
                },
                key: "backspace".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(
            encode_key_event(&ev_cmd_bs, false).as_deref(),
            Some(b"\x15".as_slice())
        );

        let ev_cmd_left = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    platform: true,
                    ..Default::default()
                },
                key: "left".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(
            encode_key_event(&ev_cmd_left, false).as_deref(),
            Some(b"\x01".as_slice())
        );

        let ev_cmd_right = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    platform: true,
                    ..Default::default()
                },
                key: "right".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(
            encode_key_event(&ev_cmd_right, false).as_deref(),
            Some(b"\x05".as_slice())
        );

        let ev_cmd_shift_left = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    platform: true,
                    shift: true,
                    ..Default::default()
                },
                key: "left".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(encode_key_event(&ev_cmd_shift_left, false), None);

        let ev_cmd_del = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    platform: true,
                    ..Default::default()
                },
                key: "delete".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(
            encode_key_event(&ev_cmd_del, false).as_deref(),
            Some(b"\x0b".as_slice())
        );

        let ev_cmd_shift_del = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers {
                    platform: true,
                    shift: true,
                    ..Default::default()
                },
                key: "delete".to_owned(),
                key_char: None,
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(encode_key_event(&ev_cmd_shift_del, false), None);
    }

    for (spec, expected) in [
        ("alt-left", b"\x1bb".as_slice()),
        ("alt-right", b"\x1bf".as_slice()),
        ("alt-delete", b"\x1bd".as_slice()),
        ("ctrl-left", b"\x1b[1;5D".as_slice()),
        ("ctrl-right", b"\x1b[1;5C".as_slice()),
        ("shift-left", b"\x1b[1;2D".as_slice()),
        ("shift-up", b"\x1b[1;2A".as_slice()),
        ("ctrl-shift-right", b"\x1b[1;6C".as_slice()),
        ("ctrl-backspace", b"\x17".as_slice()),
        ("ctrl-delete", b"\x1b[3;5~".as_slice()),
        ("shift-home", b"\x1b[1;2H".as_slice()),
        ("shift-end", b"\x1b[1;2F".as_slice()),
    ] {
        let ev = KeyDownEvent {
            keystroke: Keystroke::parse(spec).expect("valid keystroke"),
            is_held: false,
            prefer_character_input: false,
        };
        assert_eq!(
            encode_key_event(&ev, false).as_deref(),
            Some(expected),
            "unexpected VT encoding for {spec}"
        );
    }

    let sgr_press = encode_mouse_event(
        TermMouseButton::Left,
        TermMouseEventType::Press,
        Modifiers::default(),
        10,
        5,
        MouseFormat::Sgr,
    );
    assert_eq!(sgr_press.as_deref(), Some(b"\x1b[<0;10;5M".as_slice()));

    let sgr_release = encode_mouse_event(
        TermMouseButton::Left,
        TermMouseEventType::Release,
        Modifiers::default(),
        10,
        5,
        MouseFormat::Sgr,
    );
    assert_eq!(sgr_release.as_deref(), Some(b"\x1b[<0;10;5m".as_slice()));
}

#[test]
fn terminal_selection_skips_collapsed_blocks_and_preserves_empty_lines() {
    let blocks = vec![
        TerminalBlock {
            id: 1,
            command: "cmd1".into(),
            working_directory: PathBuf::from("."),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![
                BlockLine::from_plain("first"),
                BlockLine::from_plain(""),
                BlockLine::from_plain("third"),
            ]),
            version: 0,
            is_collapsed: false,
            is_alternate_buffer: false,
        },
        TerminalBlock {
            id: 2,
            command: "cmd2".into(),
            working_directory: PathBuf::from("."),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![BlockLine::from_plain("hidden")]),
            version: 0,
            is_collapsed: true,
            is_alternate_buffer: false,
        },
        TerminalBlock {
            id: 3,
            command: "cmd3".into(),
            working_directory: PathBuf::from("."),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![BlockLine::from_plain("end")]),
            version: 0,
            is_collapsed: false,
            is_alternate_buffer: false,
        },
    ];

    let state = TerminalScrollState {
        selection: Some(TerminalSelection {
            anchor: TerminalPoint::new(0, 0, 0),
            head: TerminalPoint::new(2, 0, 99),
        }),
        ..Default::default()
    };
    assert_eq!(
        state.selected_text(&blocks).as_deref(),
        Some("first\n\nthird\nend")
    );
}

#[test]
fn multiline_input_vertical_cursor_navigation() {
    let mut view = BlockViewState {
        input_text: "echo 1\nsdf\nasdfa".to_owned(),
        cursor_pos: "echo 1\nsdf\nasdf".len(), // line 2, col 4
        ..Default::default()
    };

    // Move up from line 2 ("asdfa", col 4) -> line 1 ("sdf", clamped to end col 3)
    assert!(view.move_cursor_vertical(-1, false));
    assert_eq!(view.cursor_pos, "echo 1\nsdf".len());

    // Move up from line 1 (goal_col 4) -> line 0 ("echo 1", col 4)
    assert!(view.move_cursor_vertical(-1, false));
    assert_eq!(view.cursor_pos, 4);

    // Already on line 0 -> returns false so history navigation can trigger
    assert!(!view.move_cursor_vertical(-1, false));

    // Move down from line 0 (goal_col 4) -> line 1 ("sdf", clamped to 3)
    assert!(view.move_cursor_vertical(1, false));
    assert_eq!(view.cursor_pos, "echo 1\nsdf".len());

    // Move down from line 1 (goal_col 4) -> line 2 ("asdfa", col 4)
    assert!(view.move_cursor_vertical(1, false));
    assert_eq!(view.cursor_pos, "echo 1\nsdf\nasdf".len());

    // Already on last line -> returns false
    assert!(!view.move_cursor_vertical(1, false));
}

#[test]
fn multiline_input_preserves_goal_col_across_short_lines() {
    let mut view = BlockViewState {
        input_text: "abcdef\n\n123456".to_owned(),
        cursor_pos: "abcdef\n\n1234".len(), // line 2, col 4
        ..Default::default()
    };

    // Up to empty line 1 -> cursor clamps to col 0, but goal_col stays 4
    assert!(view.move_cursor_vertical(-1, false));
    assert_eq!(view.cursor_pos, "abcdef\n".len());

    // Up again to line 0 -> restores col 4 ("abcd|ef")
    assert!(view.move_cursor_vertical(-1, false));
    assert_eq!(view.cursor_pos, 4);

    // Down to line 1 -> col 0, then Down to line 2 -> col 4 again
    assert!(view.move_cursor_vertical(1, false));
    assert_eq!(view.cursor_pos, "abcdef\n".len());
    assert!(view.move_cursor_vertical(1, false));
    assert_eq!(view.cursor_pos, "abcdef\n\n1234".len());
}

#[test]
fn input_selection_and_undo_redo_work_end_to_end() {
    let mut view = BlockViewState::default();
    view.insert_str("hello ");
    view.insert_str("world");
    assert_eq!(view.input_text, "hello world");
    assert_eq!(view.cursor_pos, 11);

    // Select "world" with Shift+Left / vertical or anchor
    view.selection_anchor = Some(6);
    view.cursor_pos = 11;
    assert_eq!(view.selected_input_text().as_deref(), Some("world"));

    // Replacing selection pushes undo snapshot and replaces only "world"
    view.insert_str("rust");
    assert_eq!(view.input_text, "hello rust");
    assert_eq!(view.cursor_pos, 10);
    assert!(view.input_selection_range().is_none());

    // Undo restores "hello world" with selection "world"
    assert!(view.undo());
    assert_eq!(view.input_text, "hello world");
    assert_eq!(view.selected_input_text().as_deref(), Some("world"));

    // Undo again -> "hello "
    assert!(view.undo());
    assert_eq!(view.input_text, "hello ");

    // Redo -> "hello world" -> Redo -> "hello rust"
    assert!(view.redo());
    assert_eq!(view.input_text, "hello world");
    assert!(view.redo());
    assert_eq!(view.input_text, "hello rust");
    assert!(!view.redo());

    // New edit after undo clears redo stack
    assert!(view.undo());
    view.insert_str("aera");
    assert_eq!(view.input_text, "hello aera");
    assert!(!view.redo());
}

#[test]
fn word_range_at_handles_boundaries_and_cyrillic() {
    let s = "foo   привет_мир bar";
    // Right edge of "foo" (index 3, right on the first space) snaps to "foo"
    assert_eq!(&s[word_range_at(s, 3)], "foo");
    // Middle of multiple spaces (index 4) selects the whitespace run
    assert_eq!(&s[word_range_at(s, 4)], "   ");
    // Inside Cyrillic identifier (even mid-char byte offset)
    let cyr_idx = s.find("привет_мир").expect("cyrillic present") + 3;
    assert_eq!(&s[word_range_at(s, cyr_idx)], "привет_мир");
    // End of string snaps to "bar"
    assert_eq!(&s[word_range_at(s, s.len())], "bar");
}

#[test]
fn block_session_alt_screen_exit_recovers_trailing_output() {
    let mut session = BlockTerminalSession::new_headless(PathBuf::from("."));
    let (start_marker, prompt_marker) = {
        let (s, p) = session.markers();
        (s.to_owned(), p.to_owned())
    };
    session.handle_pty_event(PtyEvent::Output(
        format!("{prompt_marker}:0:/tmp\n").into_bytes(),
    ));
    session.execute("vim");
    session.handle_pty_event(PtyEvent::Output(
        format!("{start_marker}\n\x1b[?1049hVIM SCREEN").into_bytes(),
    ));
    assert!(session.is_alternate_buffer_active);

    // Exit alternate screen + print trailing text + split prompt_marker in next chunk
    let exit_chunk = format!("\x1b[?1049lafter vim\n{prompt_marker}:0:/tmp\n");
    session.handle_pty_event(PtyEvent::Output(exit_chunk.into_bytes()));
    assert!(!session.is_alternate_buffer_active);
    assert_eq!(session.blocks[0].status, BlockStatus::Success);
    assert_eq!(session.blocks[0].plain_output(), "after vim");
}

#[test]
fn terminal_search_finds_navigates_and_skips_collapsed() {
    let blocks = vec![
        TerminalBlock {
            id: 1,
            command: "cmd1".into(),
            working_directory: PathBuf::from("."),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![
                BlockLine::from_plain("Error: first issue"),
                BlockLine::from_plain("ok line"),
            ]),
            version: 0,
            is_collapsed: false,
            is_alternate_buffer: false,
        },
        TerminalBlock {
            id: 2,
            command: "cmd2".into(),
            working_directory: PathBuf::from("."),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![BlockLine::from_plain("error: collapsed")]),
            version: 0,
            is_collapsed: true,
            is_alternate_buffer: false,
        },
        TerminalBlock {
            id: 3,
            command: "cmd3".into(),
            working_directory: PathBuf::from("."),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![BlockLine::from_plain("second ERROR here")]),
            version: 0,
            is_collapsed: false,
            is_alternate_buffer: false,
        },
    ];

    let mut state = TerminalScrollState {
        search_open: true,
        search_query: "error".to_owned(),
        last_viewport_height: 40.0,
        ..Default::default()
    };
    state.update_search_matches(&blocks);
    assert_eq!(state.search_matches.len(), 2);
    assert_eq!(state.search_matches[0].block_idx, 0);
    assert_eq!(state.search_matches[0].start_col, 0);
    assert_eq!(state.search_matches[1].block_idx, 2);
    assert_eq!(state.search_matches[1].start_col, 7);

    state.next_search_match(&blocks);
    assert_eq!(state.active_search_match, 1);
    assert!(!state.stick_to_bottom);

    state.next_search_match(&blocks);
    assert_eq!(state.active_search_match, 0);

    state.prev_search_match(&blocks);
    assert_eq!(state.active_search_match, 1);

    state.close_search();
    assert!(!state.search_open);
    assert_eq!(
        state.search_matches,
        [] as [crate::block_element::TerminalSearchMatch; 0]
    );
}

#[test]
fn block_session_strips_pty_crlf_around_markers() {
    let mut session = BlockTerminalSession::new_headless(PathBuf::from("."));
    let (start_marker, prompt_marker) = {
        let (s, p) = session.markers();
        (s.to_owned(), p.to_owned())
    };
    session.handle_pty_event(PtyEvent::Output(
        format!("\r\n{prompt_marker}:0:/tmp\r\n").into_bytes(),
    ));

    session.execute("pwd");
    let pty_output = format!(
        "\r\n{start_marker}\r\n/workspace/aera\r\n\r\n{prompt_marker}:0:/workspace/aera\r\n"
    );
    session.handle_pty_event(PtyEvent::Output(pty_output.into_bytes()));

    assert_eq!(session.blocks[0].lines.len(), 1);
    assert_eq!(session.blocks[0].lines[0].raw_text, "/workspace/aera");

    // ConPTY may inject trailing ANSI CSI/OSC sequences before `\r\n` on the prompt marker line.
    session.handle_pty_event(PtyEvent::Output(
        format!("\r\n{prompt_marker}:0:C:\\work\\repo\x1b[?25h\x1b[K\r\n").into_bytes(),
    ));
    assert_eq!(session.current_directory, PathBuf::from(r"C:\work\repo"));
}

#[test]
fn open_search_prefills_from_block_and_input_selection() {
    let mut session = BlockTerminalSession::new_headless(PathBuf::from("."));
    let (_, prompt_marker) = {
        let (s, p) = session.markers();
        (s.to_owned(), p.to_owned())
    };
    session.handle_pty_event(PtyEvent::Output(
        format!("{prompt_marker}:0:/tmp\n").into_bytes(),
    ));
    session.blocks.push(TerminalBlock {
        id: 42,
        command: "cargo test".into(),
        working_directory: PathBuf::from("."),
        git_branch: None,
        start_time: Instant::now(),
        end_time: None,
        exit_code: Some(0),
        status: BlockStatus::Success,
        lines: VecDeque::from(vec![
            BlockLine::from_plain("warning: unused var"),
            BlockLine::from_plain("error: failed here"),
            BlockLine::from_plain("another warning"),
        ]),
        version: 0,
        is_collapsed: false,
        is_alternate_buffer: false,
    });

    // 1. Pre-fill from block output selection ("warning")
    let mut view = BlockViewState::default();
    view.scroll_state.selection = Some(TerminalSelection {
        anchor: TerminalPoint::new(0, 0, 0),
        head: TerminalPoint::new(0, 0, "warning".len()),
    });
    view.open_search(&session);
    assert!(view.scroll_state.search_open);
    assert_eq!(view.scroll_state.search_query, "warning");
    assert_eq!(view.scroll_state.search_matches.len(), 2);

    // 2. Pre-fill from input selection ("error") overrides when input selection is active
    view.input_text = "cargo error".to_owned();
    view.selection_anchor = Some(6);
    view.cursor_pos = 11;
    view.open_search(&session);
    assert_eq!(view.scroll_state.search_query, "error");
    assert_eq!(view.scroll_state.search_matches.len(), 1);
    assert_eq!(view.scroll_state.search_matches[0].line_idx, 1);
}

#[test]
fn screen_handles_rep_bce_zero_width_and_sync_output() {
    let mut screen = TerminalScreen::new(10, 4);
    let mut parser = vte::Parser::new();

    // Synchronized output mode 2026
    parser.advance(&mut screen, b"\x1b[?2026h");
    assert!(screen.synchronized_output);
    parser.advance(&mut screen, b"\x1b[?2026l");
    assert!(!screen.synchronized_output);

    // REP (CSI Ps b) repeats space with active background color
    parser.advance(&mut screen, b"\x1b[48;5;238m \x1b[4b");
    assert_eq!(screen.cursor_x, 5);
    for cell in screen.lines[0].cells.iter().take(5) {
        assert_eq!(cell.ch(), ' ');
        assert_eq!(cell.bg, TerminalColor::Indexed(238));
    }

    // BCE on EL (CSI K) fills remaining cells with current background color
    parser.advance(&mut screen, b"\x1b[K");
    assert_eq!(screen.lines[0].cells[9].bg, TerminalColor::Indexed(238));

    // Zero-width variation selector U+FE0F after ⚠ does not advance cursor_x
    parser.advance(&mut screen, "\x1b[2;1H\x1b[0m⚠\u{FE0F} 2".as_bytes());
    assert_eq!(screen.lines[1].cells[0].ch(), '⚠');
    assert_eq!(screen.lines[1].cells[1].ch(), ' ');
    assert_eq!(screen.lines[1].cells[2].ch(), '2');
    assert_eq!(screen.cursor_x, 3);

    // Colon-syntax SGR (ITU T.416) & 4:0 underline off
    parser.advance(&mut screen, b"\x1b[38:2::10:20:30;4:3mA\x1b[4:0mB");
    assert_eq!(screen.lines[1].cells[3].fg, TerminalColor::Rgb(10, 20, 30));
    assert!(screen.lines[1].cells[3].attrs().underline());
    assert!(!screen.lines[1].cells[4].attrs().underline());

    // DSR (CSI 6 n), DA1 (CSI c), and DECRPM (CSI ? 2026 $ p)
    parser.advance(&mut screen, b"\x1b[?2026h\x1b[?2026$p\x1b[6n\x1b[c");
    assert_eq!(
        screen.drain_responses(),
        vec![
            b"\x1b[?2026;1$y".to_vec(),
            b"\x1b[2;6R".to_vec(),
            b"\x1b[?62;22c".to_vec(),
        ]
    );
}

#[test]
fn block_session_flushes_trailing_output_without_marker_delay_and_handles_split_prompt() {
    let mut session = BlockTerminalSession::new_headless(PathBuf::from("."));
    let (start_marker, prompt_marker) = {
        let (s, p) = session.markers();
        (s.to_owned(), p.to_owned())
    };
    session.handle_pty_event(PtyEvent::Output(
        format!("{prompt_marker}:0:/tmp\n").into_bytes(),
    ));

    session.execute("interactive-prompt");
    // Unterminated output without marker prefix must flush immediately (even < marker len).
    session.handle_pty_event(PtyEvent::Output(
        format!("{start_marker}\nPassword: ").into_bytes(),
    ));
    assert_eq!(session.blocks[0].plain_output(), "Password: ");

    // Trailing partial prefix of prompt_marker is held back until the rest arrives.
    let split_at = prompt_marker.len() / 2;
    let partial = format!("ok\n{}", &prompt_marker[..split_at]);
    session.handle_pty_event(PtyEvent::Output(partial.into_bytes()));
    assert_eq!(session.blocks[0].status, BlockStatus::Running);
    assert_eq!(session.blocks[0].plain_output(), "Password: ok");

    let rest = format!("{}:0:/tmp\n", &prompt_marker[split_at..]);
    session.handle_pty_event(PtyEvent::Output(rest.into_bytes()));
    assert_eq!(session.blocks[0].status, BlockStatus::Success);
    assert_eq!(session.blocks[0].plain_output(), "Password: ok");
}

fn make_test_slot(
    id: u64,
    tab_id: u64,
    block_id: u64,
    after_line_idx: usize,
    height_in_lines: usize,
) -> TerminalInlineQuoteSlot {
    TerminalInlineQuoteSlot {
        block: TerminalInlineQuoteBlock {
            id,
            tab_id,
            block_id,
            after_line_idx,
            height_in_lines,
        },
        highlight: TerminalQuoteHighlightRange {
            block_id: id,
            start_block_id: block_id,
            start_line_idx: after_line_idx,
            start_col: 0,
            end_block_id: block_id,
            end_line_idx: after_line_idx,
            end_col: 4,
        },
        render: Arc::new(|_, _| div().into_any_element()),
    }
}

#[test]
fn inline_quote_geometry_with_multiple_slots_and_collapsed_blocks() {
    let blocks = vec![
        TerminalBlock {
            id: 10,
            command: "cargo test".into(),
            working_directory: PathBuf::from("/repo"),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![
                BlockLine::from_plain("line 0"),
                BlockLine::from_plain("line 1"),
                BlockLine::from_plain("line 2"),
                BlockLine::from_plain("line 3"),
            ]),
            version: 0,
            is_collapsed: false,
            is_alternate_buffer: false,
        },
        TerminalBlock {
            id: 20,
            command: "collapsed".into(),
            working_directory: PathBuf::from("/repo"),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![BlockLine::from_plain("hidden line")]),
            version: 0,
            is_collapsed: true,
            is_alternate_buffer: false,
        },
    ];

    let slots = vec![
        make_test_slot(1, 1, 10, 0, 2),
        make_test_slot(2, 1, 10, 2, 1),
        // Slot inside collapsed block 20 must not expand collapsed height
        make_test_slot(3, 1, 20, 0, 3),
    ];

    let lh = f64::from(LINE_HEIGHT);
    let body_top = f64::from(HEADER_HEIGHT + BODY_PAD_TOP);

    // Line offsets inside block 10
    assert!((line_y_offset_in_block(&blocks[0], 0, &slots) - body_top).abs() < 1e-6);
    assert!(
        (slot_y_offset_in_block(&blocks[0], 0, &slots).expect("slot 0") - (body_top + lh)).abs()
            < 1e-6
    );
    assert!((line_y_offset_in_block(&blocks[0], 1, &slots) - (body_top + 3.0 * lh)).abs() < 1e-6);
    assert!((line_y_offset_in_block(&blocks[0], 2, &slots) - (body_top + 4.0 * lh)).abs() < 1e-6);
    assert!(
        (slot_y_offset_in_block(&blocks[0], 1, &slots).expect("slot 1") - (body_top + 5.0 * lh))
            .abs()
            < 1e-6
    );
    assert!((line_y_offset_in_block(&blocks[0], 3, &slots) - (body_top + 6.0 * lh)).abs() < 1e-6);

    // Reverse hit-test: rel_body_y in lines & inside slots
    assert_eq!(line_idx_for_body_y(&blocks[0], 0.5 * lh, &slots), 0);
    assert_eq!(line_idx_for_body_y(&blocks[0], 1.5 * lh, &slots), 0); // inside slot 0 after line 0
    assert_eq!(line_idx_for_body_y(&blocks[0], 3.2 * lh, &slots), 1);
    assert_eq!(line_idx_for_body_y(&blocks[0], 5.4 * lh, &slots), 2); // inside slot 1 after line 2
    assert_eq!(line_idx_for_body_y(&blocks[0], 6.2 * lh, &slots), 3);

    // Collapsed block has None slot offset and unexpanded range height
    assert!(slot_y_offset_in_block(&blocks[1], 2, &slots).is_none());
    let (ranges, total_h) = compute_block_ranges_with_slots(&blocks, &slots);
    let expected_b0 =
        f64::from(HEADER_HEIGHT + BODY_PAD_TOP + BODY_PAD_BOTTOM + BORDER_HEIGHT) + 7.0 * lh;
    let expected_b1 = f64::from(HEADER_HEIGHT + BORDER_HEIGHT);
    assert!((ranges[0].y_end - expected_b0).abs() < 1e-6);
    assert!((ranges[1].y_start - expected_b0).abs() < 1e-6);
    assert!((total_h - (expected_b0 + expected_b1)).abs() < 1e-6);
}

#[test]
fn try_extract_quote_request_and_selection_arming() {
    let mut session = BlockTerminalSession::new_headless(PathBuf::from("/workspace"));
    session.blocks.push(TerminalBlock {
        id: 101,
        command: "git status".into(),
        working_directory: PathBuf::from("/workspace"),
        git_branch: None,
        start_time: Instant::now(),
        end_time: None,
        exit_code: Some(0),
        status: BlockStatus::Success,
        lines: VecDeque::from(vec![
            BlockLine::from_plain("On branch main"),
            BlockLine::from_plain("modified: src/app.rs"),
        ]),
        version: 0,
        is_collapsed: false,
        is_alternate_buffer: false,
    });
    session.blocks.push(TerminalBlock {
        id: 102,
        command: "cargo check".into(),
        working_directory: PathBuf::from("/workspace/sub"),
        git_branch: None,
        start_time: Instant::now(),
        end_time: None,
        exit_code: Some(1),
        status: BlockStatus::Failure,
        lines: VecDeque::from(vec![BlockLine::from_plain("error: expected `;`")]),
        version: 0,
        is_collapsed: false,
        is_alternate_buffer: false,
    });

    let key_event = |key: &str, ch: Option<&str>, mods: Modifiers| KeyDownEvent {
        keystroke: Keystroke {
            modifiers: mods,
            key: key.to_string(),
            key_char: ch.map(str::to_string),
        },
        is_held: false,
        prefer_character_input: false,
    };

    let mut view = BlockViewState::default();
    view.scroll_state.selection = Some(TerminalSelection {
        anchor: TerminalPoint::new(0, 1, "modified: ".len()),
        head: TerminalPoint::new(0, 1, "modified: src/app.rs".len()),
    });

    // Not armed yet -> does NOT quote (allows shell command typing)
    let typed_q = key_event("q", Some("q"), Modifiers::default());
    assert!(view.try_extract_quote_request(&typed_q, &session).is_none());

    // Armed -> printable key triggers single-line quote with surrounding line context
    view.scroll_state.output_selection_armed = true;
    let (q1, ch1) = view
        .try_extract_quote_request(&typed_q, &session)
        .expect("armed quote request");
    assert_eq!(ch1, "q");
    assert_eq!(q1.start_block_id, 101);
    assert_eq!(q1.end_block_id, 101);
    assert_eq!(q1.start_line_idx, 1);
    assert_eq!(q1.end_line_idx, 1);
    assert_eq!(q1.command, "git status");
    assert_eq!(q1.working_directory, "/workspace");
    assert_eq!(q1.selected_text, "src/app.rs");
    assert_eq!(q1.context_text, "modified: src/app.rs");

    // Non-ASCII printable key works too
    let typed_cyr = key_event("п", Some("п"), Modifiers::default());
    assert_eq!(
        view.try_extract_quote_request(&typed_cyr, &session)
            .expect("cyrillic")
            .1,
        "п"
    );

    // Space / Cmd+c / Ctrl+c / search_open / folder_menu_open / active input selection must be ignored
    let space = key_event("space", Some(" "), Modifiers::default());
    assert!(view.try_extract_quote_request(&space, &session).is_none());
    let cmd_c = key_event(
        "c",
        Some("c"),
        Modifiers {
            platform: true,
            ..Default::default()
        },
    );
    assert!(view.try_extract_quote_request(&cmd_c, &session).is_none());

    view.scroll_state.search_open = true;
    assert!(view.try_extract_quote_request(&typed_q, &session).is_none());
    view.scroll_state.search_open = false;

    view.input_text = "ls".into();
    view.selection_anchor = Some(0);
    view.cursor_pos = 2;
    assert!(view.try_extract_quote_request(&typed_q, &session).is_none());
    view.selection_anchor = None;

    // Cross-block selection uses end_block metadata
    view.scroll_state.selection = Some(TerminalSelection {
        anchor: TerminalPoint::new(0, 1, 10),
        head: TerminalPoint::new(1, 0, 5),
    });
    let (cross, _) = view
        .try_extract_quote_request(&typed_q, &session)
        .expect("cross block");
    assert_eq!(cross.start_block_id, 101);
    assert_eq!(cross.end_block_id, 102);
    assert_eq!(cross.command, "cargo check");
    assert_eq!(cross.working_directory, "/workspace/sub");
    assert_eq!(cross.selected_text, "src/app.rs\nerror");
    assert_eq!(
        cross.context_text,
        "modified: src/app.rs\nerror: expected `;`"
    );

    // clear_selection disarms output_selection_armed
    view.scroll_state.clear_selection();
    assert!(!view.scroll_state.output_selection_armed);
}

#[gpui::test]
fn terminal_panel_inline_quote_lifecycle_and_removal_events(cx: &mut TestAppContext) {
    let emitted_quotes = Rc::new(RefCell::new(Vec::new()));
    let removed_ids: Rc<RefCell<Vec<u64>>> = Rc::new(RefCell::new(Vec::new()));

    let panel = cx.new(|cx| {
        let mut p =
            TerminalPanel::new_headless(PathBuf::from("/repo"), TerminalTheme::default(), cx)
                .with_inline_quote_enabled(true);
        let tab = p.active_tab_mut().expect("active tab");
        tab.block_session.blocks.push(TerminalBlock {
            id: 500,
            command: "cargo test".into(),
            working_directory: PathBuf::from("/repo"),
            git_branch: None,
            start_time: Instant::now(),
            end_time: None,
            exit_code: Some(0),
            status: BlockStatus::Success,
            lines: VecDeque::from(vec![
                BlockLine::from_plain("running 2 tests"),
                BlockLine::from_plain("test foo ... FAILED"),
            ]),
            version: 0,
            is_collapsed: false,
            is_alternate_buffer: false,
        });
        tab.block_view_state.scroll_state.selection = Some(TerminalSelection {
            anchor: TerminalPoint::new(0, 1, 13),
            head: TerminalPoint::new(0, 1, 19),
        });
        tab.block_view_state.scroll_state.output_selection_armed = true;
        p
    });

    let q_log = emitted_quotes.clone();
    let r_log = removed_ids.clone();
    cx.update(|cx| {
        cx.subscribe(&panel, move |_, ev: &TerminalPanelEvent, _| match ev {
            TerminalPanelEvent::InlineQuoteRequested {
                tab_id,
                end_block_id,
                selected_text,
                initial_char,
                ..
            } => {
                q_log.borrow_mut().push((
                    *tab_id,
                    *end_block_id,
                    selected_text.clone(),
                    initial_char.clone(),
                ));
            }
            TerminalPanelEvent::InlineQuoteSlotsRemoved(ids) => {
                r_log.borrow_mut().extend(ids.iter().copied());
            }
        })
        .detach();
    });

    // Trigger inline quote emission
    let tab_id = cx.update(|cx| {
        let ev = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: "w".into(),
                key_char: Some("w".into()),
            },
            is_held: false,
            prefer_character_input: false,
        };
        let emitted = panel.update(cx, |p, cx| p.try_emit_inline_quote(&ev, cx));
        assert!(emitted);
        panel.read(cx).active_tab().expect("tab").id
    });
    assert_eq!(
        *emitted_quotes.borrow(),
        vec![(tab_id, 500, "FAILED".to_string(), "w".to_string())]
    );

    // Insert slot -> clears selection & disarms arm flag, supports lookup & resize
    cx.update(|cx| {
        let mut slot = make_test_slot(77, tab_id, 500, 1, 1);
        slot.highlight.start_col = 13;
        slot.highlight.end_col = 19;
        panel.update(cx, |p, cx| {
            p.insert_inline_quote_slot(slot, cx);
            assert_eq!(
                p.find_inline_quote_slot(tab_id, 500, 1, 13, 500, 1, 19),
                Some(77)
            );
            assert_eq!(p.inline_quote_slot_height(77), Some(1));
            p.set_inline_quote_height(77, 3, cx);
            assert_eq!(p.inline_quote_slot_height(77), Some(3));
            let tab = p.active_tab().expect("tab");
            assert!(tab.block_view_state.scroll_state.selection.is_none());
            assert!(!tab.block_view_state.scroll_state.output_selection_armed);
        });
    });

    // Restarting active tab removes slot & emits InlineQuoteSlotsRemoved
    cx.update(|cx| {
        panel.update(cx, crate::TerminalPanel::restart_active);
        assert_eq!(panel.read(cx).inline_quote_slot_height(77), None);
    });
    assert_eq!(*removed_ids.borrow(), vec![77]);

    // Closing a tab with an active slot emits InlineQuoteSlotsRemoved too
    cx.update(|cx| {
        let slot = make_test_slot(88, tab_id, 500, 0, 1);
        panel.update(cx, |p, cx| {
            p.insert_inline_quote_slot(slot, cx);
            p.close_tab(tab_id, cx);
        });
    });
    assert_eq!(*removed_ids.borrow(), vec![77, 88]);
}

#[test]
fn plain_block_lines_allocate_zero_spans_and_stay_compact() {
    assert_eq!(std::mem::size_of::<crate::color::CellAttributes>(), 1);
    assert_eq!(std::mem::size_of::<crate::screen::TerminalCell>(), 12);
    assert_eq!(std::mem::size_of::<crate::ansi::StyledSpan>(), 20);
    assert_eq!(std::mem::size_of::<BlockLine>(), 40);

    let plain = BlockLine::from_plain("hello plain world");
    assert!(plain.spans.is_empty());

    let mut parser = AnsiOutputParser::new();
    parser.push_str("plain line one\nplain line two\n\x1b[31mred\x1b[0m\n");
    let lines = parser.snapshot_lines();
    assert_eq!(lines.len(), 3);
    assert!(lines[0].spans.is_empty());
    assert!(lines[1].spans.is_empty());
    assert_eq!(lines[2].spans.len(), 1);
    assert_eq!(lines[2].spans[0].fg, TerminalColor::Indexed(1));
}

#[test]
fn block_session_caps_lines_blocks_and_command_history() {
    let mut session = BlockTerminalSession::new_headless(PathBuf::from("."));
    let (start_marker, prompt_marker) = {
        let (s, p) = session.markers();
        (s.to_owned(), p.to_owned())
    };
    session.handle_pty_event(PtyEvent::Output(
        format!("{prompt_marker}:0:/tmp\n").into_bytes(),
    ));

    // Exceed MAX_BLOCK_LINES in a single block -> caps at MAX_BLOCK_LINES keeping the tail.
    session.execute("seq 1 55000");
    let mut big = String::with_capacity(55_000 * 8);
    big.push_str(&start_marker);
    big.push('\n');
    for i in 0..(MAX_BLOCK_LINES + 500) {
        big.push_str("row ");
        big.push_str(&i.to_string());
        big.push('\n');
    }
    big.push_str(&prompt_marker);
    big.push_str(":0:/tmp\n");
    session.handle_pty_event(PtyEvent::Output(big.into_bytes()));
    assert_eq!(session.blocks.len(), 1);
    assert_eq!(session.blocks[0].lines.len(), MAX_BLOCK_LINES);
    assert_eq!(session.blocks[0].lines[0].raw_text, "row 500");
    assert_eq!(
        session.blocks[0].lines.back().map(|l| l.raw_text.as_str()),
        Some("row 50499")
    );

    // Exceed MAX_TERMINAL_BLOCKS and MAX_COMMAND_HISTORY -> bounded cleanly.
    for i in 0..(MAX_COMMAND_HISTORY + 50) {
        let cmd = format!("echo {i}");
        session.execute(&cmd);
        let done = format!("{start_marker}\nok {i}\n{prompt_marker}:0:/tmp\n");
        session.handle_pty_event(PtyEvent::Output(done.into_bytes()));
    }
    assert!(session.blocks.len() <= MAX_TERMINAL_BLOCKS);
    assert_eq!(session.command_history.len(), MAX_COMMAND_HISTORY);
    assert_eq!(
        session.command_history.last().map(String::as_str),
        Some("echo 1049")
    );
}

#[test]
fn terminal_screen_trims_scrollback_blanks_and_caps_scrollback() {
    let mut screen = TerminalScreen::new(120, 4);
    screen.max_scrollback = 10;
    let mut parser = vte::Parser::new();

    for i in 0..50 {
        parser.advance(&mut screen, format!("line {i}\r\n").as_bytes());
    }
    assert_eq!(screen.scrollback.len(), 10);
    assert_eq!(screen.lines.len(), 4);
    // 50 CRLF lines push 47 rows into scrollback; last 10 start at line 37.
    assert_eq!(screen.scrollback[0].plain_text(), "line 37");
    // Trailing blank cells on 120-column line are trimmed in scrollback.
    assert!(screen.scrollback[0].cells.len() < 120);
    assert_eq!(screen.scrollback[0].cells.len(), "line 37".len());
}

#[test]
fn terminal_shape_cache_soa_and_search_cursor_invariants() {
    assert_eq!(
        std::mem::size_of::<crate::block_element::ShapeCacheKey>(),
        24
    );
    let mut cache = TerminalShapeCache::new();
    assert!(cache.get(1, 0, 1, false).is_none());

    cache.insert(1, 0, 1, false, gpui::ShapedLine::default());
    assert!(cache.get(1, 0, 1, false).is_some());
    assert!(cache.get(1, 0, 1, true).is_none());
    assert!(cache.get(1, 0, 2, false).is_none());
    assert!(cache.get(2, 0, 1, false).is_none());

    let mut state = TerminalScrollState {
        search_open: true,
        search_query: "hit".to_owned(),
        ..Default::default()
    };
    let mut blocks = Vec::new();
    for b in 0..3 {
        let mut lines = VecDeque::new();
        for l in 0..500 {
            lines.push_back(BlockLine::from_plain(if l % 2 == 0 {
                "hit once hit twice"
            } else {
                "nope"
            }));
        }
        blocks.push(TerminalBlock {
            id: (b + 1) as u64,
            command: format!("cmd {b}"),
            working_directory: PathBuf::from("."),
            git_branch: None,
            lines,
            status: BlockStatus::Success,
            exit_code: Some(0),
            start_time: Instant::now(),
            end_time: Some(Instant::now()),
            is_collapsed: false,
            is_alternate_buffer: false,
            version: 1,
        });
    }
    state.update_search_matches(&blocks);
    assert!(state.search_matches.len() > 1024);
    for pair in state.search_matches.windows(2) {
        assert!(
            (pair[0].block_idx, pair[0].line_idx, pair[0].start_col)
                < (pair[1].block_idx, pair[1].line_idx, pair[1].start_col)
        );
    }
    state.close_search();
    assert_eq!(state.search_matches.len(), 0);
    assert_eq!(state.search_matches.capacity(), 0);
}

#[gpui::test]
fn terminal_search_bar_uses_text_input_with_focus_and_sync(cx: &mut TestAppContext) {
    cx.update(crate::init);

    let window = cx.add_window(|_, cx| {
        let mut p = TerminalPanel::new_headless(PathBuf::from("."), TerminalTheme::default(), cx);
        let tab = p.active_tab_mut().expect("active tab");
        let mut lines = VecDeque::new();
        lines.push_back(BlockLine::from_plain("skills tmp"));
        lines.push_back(BlockLine::from_plain("src skills"));
        tab.block_session.blocks.push(TerminalBlock {
            id: 900,
            command: "ls".to_owned(),
            working_directory: PathBuf::from("."),
            git_branch: None,
            lines,
            status: BlockStatus::Success,
            exit_code: Some(0),
            start_time: Instant::now(),
            end_time: Some(Instant::now()),
            is_collapsed: false,
            is_alternate_buffer: false,
            version: 1,
        });
        p
    });

    let panel = window.root(cx).expect("root panel");
    let (input_focus, search_focus) = panel.read_with(cx, |p, _| {
        let tab = p.active_tab().expect("active tab");
        (tab.input_focus.clone(), tab.search_focus.clone())
    });

    cx.update_window(window.into(), |_, window, cx| {
        window.focus(&input_focus, cx);
    })
    .expect("focus input");
    cx.run_until_parked();

    cx.simulate_keystrokes(window.into(), &aera_ui::adapt_test_keystrokes("cmd-f"));
    cx.run_until_parked();

    let (search_open, search_focused) = cx
        .update_window(window.into(), |_, window, cx| {
            let open = panel
                .read(cx)
                .active_tab()
                .expect("tab")
                .block_view_state
                .scroll_state
                .search_open;
            (open, search_focus.is_focused(window))
        })
        .expect("window read");
    assert!(search_open);
    assert!(search_focused);

    cx.simulate_input(window.into(), "skills");
    cx.run_until_parked();

    panel.read_with(cx, |p, cx| {
        let tab = p.active_tab().expect("tab");
        assert_eq!(tab.search_input.read(cx).value(), "skills");
        assert_eq!(tab.block_view_state.scroll_state.search_query, "skills");
        assert_eq!(tab.block_view_state.scroll_state.search_matches.len(), 2);
        assert_eq!(tab.block_view_state.scroll_state.active_search_match, 0);
    });

    cx.simulate_keystrokes(window.into(), "enter");
    cx.run_until_parked();
    panel.read_with(cx, |p, _| {
        let tab = p.active_tab().expect("tab");
        assert_eq!(tab.block_view_state.scroll_state.active_search_match, 1);
    });

    cx.simulate_keystrokes(window.into(), "escape");
    cx.run_until_parked();

    let (closed, input_refocused) = cx
        .update_window(window.into(), |_, window, cx| {
            let p = panel.read(cx);
            let tab = p.active_tab().expect("tab");
            (
                !tab.block_view_state.scroll_state.search_open
                    && tab.search_input.read(cx).value().is_empty(),
                input_focus.is_focused(window),
            )
        })
        .expect("window read");
    assert!(closed);
    assert!(input_refocused);

    let tab_id = panel.read_with(cx, |p, _| p.active_tab().expect("tab").id);
    panel.update(cx, |p, cx| p.close_tab(tab_id, cx));
    cx.run_until_parked();
}

struct TempTestDir(PathBuf);

impl TempTestDir {
    fn new(name: &str) -> Self {
        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("aera_terminal_{name}_{}_{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp test dir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn shell_kind_detection_and_dialect_formatting() {
    assert_eq!(ShellKind::detect("/bin/zsh"), ShellKind::Zsh);
    assert_eq!(
        ShellKind::detect("\"/usr/local/bin/bash\""),
        ShellKind::Bash
    );
    assert_eq!(ShellKind::detect("/opt/homebrew/bin/fish"), ShellKind::Fish);
    assert_eq!(
        ShellKind::detect(r"C:\Program Files\PowerShell\7\pwsh.exe"),
        ShellKind::Pwsh
    );
    assert_eq!(ShellKind::detect("powershell.EXE"), ShellKind::Pwsh);
    assert_eq!(ShellKind::detect("cmd.exe"), ShellKind::Unknown);

    assert_eq!(ShellKind::Zsh.login_args(), &["-l"]);
    assert_eq!(ShellKind::Pwsh.login_args(), &["-NoLogo"]);
    assert!(ShellKind::Zsh.supports_native_completion());
    assert!(ShellKind::Fish.supports_native_completion());
    assert!(ShellKind::Pwsh.supports_native_completion());
    assert!(!ShellKind::Bash.supports_native_completion());
    assert!(!ShellKind::Unknown.supports_native_completion());

    assert_eq!(ShellKind::Zsh.escape_path("plain_file.rs"), "plain_file.rs");
    assert_eq!(
        ShellKind::Zsh.escape_path("my dir/$file"),
        r"my\ dir/\$file"
    );
    assert_eq!(
        ShellKind::Pwsh.escape_path("my dir/$file"),
        "my` dir/`$file"
    );

    assert_eq!(
        ShellKind::Zsh.format_complete_invocation(9, "git \"diff\""),
        Some(" __aera_complete 9 \"git \\\"diff\\\"\"\n".to_owned())
    );
    assert_eq!(
        ShellKind::Pwsh.format_complete_invocation(9, "git 'diff'"),
        Some("__aera_complete '9' 'git ''diff'''\r".to_owned())
    );
    assert_eq!(ShellKind::Bash.format_complete_invocation(9, "git"), None);

    assert_eq!(
        ShellKind::Zsh.format_cd_command(Path::new("/tmp/a'b")),
        " cd '/tmp/a'\\''b'\n"
    );
    assert_eq!(
        ShellKind::Pwsh.format_cd_command(Path::new("C:\\a'b")),
        "Set-Location -LiteralPath 'C:\\a''b'\r"
    );

    let zsh_init = ShellKind::Zsh.init_script("STARTMARK", "PROMPTMARK");
    assert!(!zsh_init.contains("STARTMARK"));
    assert!(!zsh_init.contains("PROMPTMARK"));
    assert!(zsh_init.contains("builtin compadd -O hits"));
    assert!(zsh_init.contains("__aera_complete"));

    let pwsh_init = ShellKind::Pwsh.init_script("STARTMARK", "PROMPTMARK");
    assert!(pwsh_init.contains("Remove-Module PSReadLine"));
    assert!(pwsh_init.contains("TabExpansion2"));
    assert!(pwsh_init.contains("__aera_complete"));
}

#[test]
fn osc_9280_parser_handles_fast_path_and_split_chunks() {
    let mut parser = Osc9280Parser::default();
    let mut batches = Vec::new();

    // Fast path: zero allocations -> Cow::Borrowed pointing directly into input.
    let plain = "regular terminal output\n";
    let filtered = parser.filter_chunk(plain, &mut batches);
    assert_eq!(batches, [] as [crate::shell::NativeCompletionBatch; 0]);
    assert!(matches!(filtered, std::borrow::Cow::Borrowed(_)));
    assert!(std::ptr::eq(filtered.as_ref(), plain));

    // Split OSC 9280 header, BEL terminator, ST terminator, and duplicate suppression.
    let mut cleaned = String::new();
    let chunks = [
        "before\x1b]9",
        "280;A;7\x07\x1b]9280;C;--am",
        "end\x07\x1b]9280;C;--amend\x07",
        "\x1b]9280;C;main\x1b\\\x1b]9280;B;7\x07after",
    ];
    let mut collected = Vec::new();
    for chunk in chunks {
        let out = parser.filter_chunk(chunk, &mut batches);
        cleaned.push_str(out.as_ref());
        collected.append(&mut batches);
    }
    assert_eq!(cleaned, "beforeafter");
    assert_eq!(collected.len(), 1);
    assert_eq!(collected[0].request_id, 7);
    assert_eq!(collected[0].items, vec!["--amend", "main"]);

    // Verify per-batch item cap.
    let mut big = String::from("\x1b]9280;A;12\x07");
    for i in 0..(MAX_NATIVE_COMPLETION_ITEMS + 20) {
        let _ = write!(big, "\x1b]9280;C;item_{i}\x07");
    }
    big.push_str("\x1b]9280;B;12\x07");
    let _ = parser.filter_chunk(&big, &mut batches);
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].request_id, 12);
    assert_eq!(batches[0].items.len(), MAX_NATIVE_COMPLETION_ITEMS);

    // BlockTerminalSession drains OSC 9280 batches without leaking them into block output.
    let mut session = BlockTerminalSession::new_headless(PathBuf::from("."));
    let (start_marker, prompt_marker) = {
        let (s, p) = session.markers();
        (s.to_owned(), p.to_owned())
    };
    session.handle_pty_event(PtyEvent::Output(
        format!("{prompt_marker}:0:/tmp\n").into_bytes(),
    ));
    session.execute("echo ok");
    let payload = format!(
        "{start_marker}\nok\n\x1b]9280;A;3\x07\x1b]9280;C;--stat\x07\x1b]9280;B;3\x07{prompt_marker}:0:/tmp\n"
    );
    session.handle_pty_event(PtyEvent::Output(payload.into_bytes()));
    let drained: Vec<_> = session.take_native_completion_batches().collect();
    assert_eq!(drained.len(), 1);
    assert_eq!(drained[0].request_id, 3);
    assert_eq!(drained[0].items, vec!["--stat"]);
    assert_eq!(session.blocks[0].plain_output(), "ok");
}

#[test]
fn completion_context_ranking_and_project_completers() {
    // Pipeline & separator parsing with quotes and dialect-specific backslashes.
    let ctx_pipe = parse_completion_context("echo hi | git co", 16, ShellKind::Zsh);
    assert_eq!(ctx_pipe.tokens, vec!["git", "co"]);
    assert_eq!(ctx_pipe.active_index, 1);
    assert_eq!(ctx_pipe.active_token, "co");
    assert_eq!(ctx_pipe.replace_from, 14);
    assert_eq!(ctx_pipe.replace_to, 16);

    let ctx_pwsh = parse_completion_context(r"cd C:\Users\Max", 15, ShellKind::Pwsh);
    assert_eq!(ctx_pwsh.active_token, r"C:\Users\Max");

    let ctx_mid = parse_completion_context("cat src/m --flag", 9, ShellKind::Zsh);
    assert_eq!(ctx_mid.replace_from, 4);
    assert_eq!(ctx_mid.replace_to, 9);

    // MatchRank ordering (ASCII fast path + Unicode fallback).
    assert_eq!(match_rank("status", "status"), Some(MatchRank::Exact));
    assert_eq!(
        match_rank("status-extra", "status"),
        Some(MatchRank::Prefix)
    );
    assert_eq!(
        match_rank("git-status", "status"),
        Some(MatchRank::WordBoundary)
    );
    assert_eq!(match_rank("mystatus", "status"), Some(MatchRank::Substring));
    assert!(matches!(
        match_rank("s_t_a_t_u_s", "status"),
        Some(MatchRank::Fuzzy(_))
    ));
    assert!(
        match_rank("status", "status").expect("exact")
            < match_rank("status-extra", "status").expect("prefix")
    );
    assert!(
        match_rank("status-extra", "status").expect("prefix")
            < match_rank("git-status", "status").expect("word boundary")
    );
    assert!(
        match_rank("git-status", "status").expect("word boundary")
            < match_rank("mystatus", "status").expect("substring")
    );
    assert!(
        match_rank("mystatus", "status").expect("substring")
            < match_rank("s_t_a_t_u_s", "status").expect("fuzzy")
    );
    assert!(match_rank("Статус-код", "статус").is_some());

    // Project workspace fixture: git repo + worktree + justfile + package.json + dirs/files.
    let tmp = TempTestDir::new("project_completers");
    let root = tmp.path();
    std::fs::create_dir_all(root.join(".git/refs/heads/feat")).expect("mkdir refs");
    std::fs::write(root.join(".git/refs/heads/main"), "0000\n").expect("write main");
    std::fs::write(root.join(".git/refs/heads/feat/osc-tab"), "0000\n").expect("write feat");
    std::fs::write(
        root.join(".git/packed-refs"),
        "# pack-refs with: peeled\n0000 refs/heads/release/v1\n^1111\n",
    )
    .expect("write packed-refs");

    let wt_gitdir = root.join(".git/worktrees/wt1");
    std::fs::create_dir_all(&wt_gitdir).expect("mkdir worktree gitdir");
    std::fs::write(wt_gitdir.join("commondir"), "../..\n").expect("write commondir");
    let wt_dir = root.join("wt_dir");
    std::fs::create_dir_all(&wt_dir).expect("mkdir wt_dir");
    std::fs::write(wt_dir.join(".git"), "gitdir: ../.git/worktrees/wt1\n")
        .expect("write .git file");

    std::fs::write(
        root.join("justfile"),
        "# comment\nalias t := test\n[private]\nexport X := '1'\ntest:\n\techo ok\n@build-all target:\n\techo build\n",
    )
    .expect("write justfile");
    std::fs::write(
        root.join("package.json"),
        "{\n  \"name\": \"app\",\n  \"scripts\": {\n    \"dev\": \"vite\",\n    \"lint:fix\": \"eslint --fix\"\n  }\n}\n",
    )
    .expect("write package.json");
    std::fs::create_dir_all(root.join("alpha dir")).expect("mkdir alpha dir");
    std::fs::create_dir_all(root.join("alpha docs")).expect("mkdir alpha docs");
    std::fs::write(root.join("alpha.txt"), "hi").expect("write alpha.txt");

    // Git branches from root and from linked worktree.
    let git_res = complete_at("git checkout feat", 17, root, &[], ShellKind::Zsh);
    assert!(
        git_res
            .items
            .iter()
            .any(|i| i.label == "feat/osc-tab" && i.kind == CompletionKind::GitBranch)
    );

    let wt_res = complete_at("git switch rel", 14, &wt_dir, &[], ShellKind::Zsh);
    assert!(
        wt_res
            .items
            .iter()
            .any(|i| i.label == "release/v1" && i.kind == CompletionKind::GitBranch)
    );

    // Just recipes.
    let just_res = complete_at("just b", 6, root, &[], ShellKind::Zsh);
    assert!(
        just_res
            .items
            .iter()
            .any(|i| i.label == "build-all" && i.kind == CompletionKind::Script)
    );

    // Package.json scripts.
    let npm_res = complete_at("npm run l", 9, root, &[], ShellKind::Zsh);
    assert!(
        npm_res
            .items
            .iter()
            .any(|i| i.label == "lint:fix" && i.kind == CompletionKind::Script)
    );
    let pnpm_res = complete_at("pnpm d", 6, root, &[], ShellKind::Zsh);
    assert!(
        pnpm_res
            .items
            .iter()
            .any(|i| i.label == "dev" && i.kind == CompletionKind::Script)
    );

    // `cd` only suggests directories and escapes spaces per ShellKind.
    let cd_zsh = complete_at("cd al", 5, root, &[], ShellKind::Zsh);
    assert!(
        cd_zsh
            .items
            .iter()
            .all(|i| i.kind == CompletionKind::Directory)
    );
    assert!(!cd_zsh.items.iter().any(|i| i.label == "alpha.txt"));
    assert!(cd_zsh.items.iter().any(|i| i.insert_text == r"alpha\ dir/"));

    let cd_pwsh = complete_at("cd al", 5, root, &[], ShellKind::Pwsh);
    assert!(cd_pwsh.items.iter().any(|i| i.insert_text == "alpha` dir/"));

    // Native matches conversion computes LCP and classifies flags/dirs/subcommands.
    let native = native_matches_to_result(
        vec!["--check".to_owned(), "--check-all".to_owned()],
        "cargo --ch",
        10,
        root,
        ShellKind::Zsh,
    );
    assert_eq!(native.longest_common_prefix.as_deref(), Some("--check"));
    assert_eq!(native.items[0].kind, CompletionKind::Flag);
}

#[test]
fn block_view_tab_expands_common_prefix_and_splices_midline() {
    let tmp = TempTestDir::new("tab_lcp");
    let root = tmp.path();
    std::fs::write(root.join("block_element.rs"), "").expect("write block_element.rs");
    std::fs::write(root.join("block_session.rs"), "").expect("write block_session.rs");

    let mut session = BlockTerminalSession::new_headless(root.to_path_buf());
    let mut view = BlockViewState {
        input_text: "cat bl --flag".to_owned(),
        cursor_pos: "cat bl".len(),
        ..Default::default()
    };

    // First Tab expands longest common prefix ("block_") inline while keeping trailing " --flag".
    assert!(view.handle_tab(&mut session).is_none());
    assert_eq!(view.input_text, "cat block_ --flag");
    assert_eq!(view.cursor_pos, "cat block_".len());
    assert!(view.suggestions_visible);
    assert_eq!(view.suggestions.len(), 2);

    // Second Tab at the same position applies the selected completion and closes popup.
    assert!(view.handle_tab(&mut session).is_none());
    assert_eq!(view.input_text, "cat block_element.rs --flag");
    assert_eq!(view.cursor_pos, "cat block_element.rs".len());
    assert!(!view.suggestions_visible);
}

#[gpui::test]
fn block_view_completions_only_open_on_tab(cx: &mut TestAppContext) {
    let tmp = TempTestDir::new("manual_tab_only");
    let root = tmp.path();
    std::fs::write(root.join("alpha.txt"), "").expect("write alpha.txt");
    std::fs::write(root.join("alpine.txt"), "").expect("write alpine.txt");

    let mut session = BlockTerminalSession::new_headless(root.to_path_buf());
    let mut view = BlockViewState::default();

    cx.update(|cx| {
        for (key, ch) in [
            ("l", "l"),
            ("s", "s"),
            ("space", " "),
            ("a", "a"),
            ("l", "l"),
        ] {
            let ev = KeyDownEvent {
                keystroke: Keystroke {
                    modifiers: Modifiers::default(),
                    key: key.to_owned(),
                    key_char: Some(ch.to_owned()),
                },
                is_held: false,
                prefer_character_input: false,
            };
            assert!(view.handle_key_down(&ev, &mut session, cx));
            assert!(!view.suggestions_visible);
        }

        let tab_ev = KeyDownEvent {
            keystroke: Keystroke::parse("tab").expect("tab keystroke"),
            is_held: false,
            prefer_character_input: false,
        };
        assert!(view.handle_key_down(&tab_ev, &mut session, cx));
        assert!(view.suggestions_visible);
        assert_eq!(view.suggestions.len(), 2);

        let space_ev = KeyDownEvent {
            keystroke: Keystroke {
                modifiers: Modifiers::default(),
                key: "space".to_owned(),
                key_char: Some(" ".to_owned()),
            },
            is_held: false,
            prefer_character_input: false,
        };
        assert!(view.handle_key_down(&space_ev, &mut session, cx));
        assert!(!view.suggestions_visible);

        view.toggle_folder_menu(root);
        assert!(view.folder_menu_open);
        let esc_ev = KeyDownEvent {
            keystroke: Keystroke::parse("escape").expect("escape keystroke"),
            is_held: false,
            prefer_character_input: false,
        };
        assert!(view.handle_key_down(&esc_ev, &mut session, cx));
        assert!(!view.folder_menu_open);
    });
}

#[gpui::test]
fn tab_rename_double_click_focuses_and_handles_arrow_keys(cx: &mut TestAppContext) {
    use gpui::{Focusable as _, MouseButton, ParentElement as _, Render, Styled as _, Window};

    struct HostView {
        panel: gpui::Entity<TerminalPanel>,
    }

    impl Render for HostView {
        fn render(
            &mut self,
            _window: &mut Window,
            cx: &mut gpui::Context<Self>,
        ) -> impl gpui::IntoElement {
            let header = self.panel.update(cx, |tp, cx| tp.render_header_extra(cx));
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(
                    div()
                        .h(gpui::px(28.0))
                        .w_full()
                        .flex()
                        .items_center()
                        .child(header),
                )
                .child(div().flex_1().min_h_0().w_full().child(self.panel.clone()))
        }
    }

    cx.update(crate::init);

    let (host, mut cx) = cx.add_window_view(|_, cx| {
        let panel = cx.new(|cx| {
            let mut p = TerminalPanel::new_headless(
                PathBuf::from("/tmp/aera-rust"),
                TerminalTheme::default(),
                cx,
            );
            p.tabs[0].custom_title = Some("aera-rust".to_owned());
            p
        });
        cx.observe(&panel, |_, _, cx| cx.notify()).detach();
        HostView { panel }
    });
    let cx = &mut cx;
    cx.run_until_parked();

    let panel = host.read_with(cx, |h, _| h.panel.clone());
    let (tab_id, input_focus, rename_focus) = panel.read_with(cx, |p, cx| {
        (
            p.tabs[0].id,
            p.tabs[0].input_focus.clone(),
            p.rename_input.focus_handle(cx),
        )
    });

    cx.update(|window, cx| {
        window.activate_window();
        window.focus(&input_focus, cx);
        window.draw(cx).clear(cx);
    });

    // Find bounds via ElementId ("term-tab", tab_id) if registered, or click near top-left of header (px(20), px(14)).
    let pos = gpui::point(gpui::px(20.0), gpui::px(14.0));
    cx.simulate_mouse_move(pos, None, Modifiers::default());
    cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.simulate_event(gpui::MouseDownEvent {
        button: MouseButton::Left,
        position: pos,
        modifiers: Modifiers::default(),
        click_count: 2,
        first_mouse: false,
    });
    cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.draw(cx).clear(cx);
    });

    let (renaming, focused_before_arrow, sel_before) = cx.update(|window, cx| {
        let p = panel.read(cx);
        (
            p.renaming_tab_id,
            rename_focus.is_focused(window),
            p.rename_input.read(cx).selected_range(),
        )
    });
    assert_eq!(
        renaming,
        Some(tab_id),
        "double click should enter rename mode"
    );
    assert!(
        focused_before_arrow,
        "rename_input should be focused after double click"
    );
    assert_eq!(sel_before, 0.."aera-rust".len());

    cx.simulate_keystrokes("left");
    cx.run_until_parked();

    let (focused_after_left, sel_after_left) = cx.update(|window, cx| {
        let p = panel.read(cx);
        (
            rename_focus.is_focused(window),
            p.rename_input.read(cx).selected_range(),
        )
    });
    assert!(
        focused_after_left,
        "rename_input should remain focused after left arrow"
    );
    assert_eq!(
        sel_after_left,
        0..0,
        "left arrow should collapse selection to start"
    );

    // Moving focus back to the terminal stops renaming.
    cx.update(|window, cx| {
        window.focus(&input_focus, cx);
        window.draw(cx).clear(cx);
    });
    cx.run_until_parked();
    let (renaming_after_blur, input_focused) = cx.update(|window, cx| {
        (
            panel.read(cx).renaming_tab_id,
            input_focus.is_focused(window),
        )
    });
    assert_eq!(
        renaming_after_blur, None,
        "moving focus to terminal should stop tab renaming"
    );
    assert!(input_focused, "terminal input should hold focus");
}

#[gpui::test]
fn remote_command_override_locks_interactive_mode_and_focuses_new_tab(cx: &mut TestAppContext) {
    use crate::TerminalDisplayMode;
    use crate::pty::TerminalCommandSpec;

    cx.update(crate::init);

    let (panel, mut cx) = cx.add_window_view(|_, cx| {
        TerminalPanel::new_headless(PathBuf::from("/tmp"), TerminalTheme::default(), cx)
    });
    let cx = &mut cx;
    cx.run_until_parked();

    assert_eq!(
        panel.read_with(cx, |p, _| p.tabs[0].display_mode),
        TerminalDisplayMode::MultiBuffer,
        "local terminal starts in MultiBuffer mode by default"
    );

    let spec = TerminalCommandSpec {
        program: "ssh".to_string(),
        args: vec!["-tt".to_string(), "prod".to_string()],
    };
    panel.update(cx, |p, cx| {
        p.set_command_override(Some(spec.clone()), Some("prod:/srv/app".to_string()), cx);
    });
    cx.run_until_parked();

    assert_eq!(
        panel.read_with(cx, |p, _| p.tabs[0].display_mode),
        TerminalDisplayMode::Interactive,
        "switching to a remote target must switch existing tabs into Interactive mode"
    );

    // Toggling mode on a remote tab must be a no-op (BlockTerminalSession is local-only).
    cx.update(|window, cx| {
        panel.update(cx, |p, cx| p.toggle_active_mode(window, cx));
    });
    cx.run_until_parked();
    assert_eq!(
        panel.read_with(cx, |p, _| p.tabs[0].display_mode),
        TerminalDisplayMode::Interactive,
        "remote tabs must stay in Interactive mode when toggling display mode"
    );

    // Creating a new tab while remote is active must focus `interactive_focus`, not `input_focus`.
    cx.update(|window, cx| {
        window.activate_window();
        panel.update(cx, |p, cx| p.create_tab(Some(window), cx));
    });
    cx.run_until_parked();
    let (new_tab_mode, interactive_focused, input_focused) = cx.update(|window, cx| {
        let p = panel.read(cx);
        let tab = p.active_tab().expect("active tab");
        (
            tab.display_mode,
            tab.interactive_focus.is_focused(window),
            tab.input_focus.is_focused(window),
        )
    });
    assert_eq!(new_tab_mode, TerminalDisplayMode::Interactive);
    assert!(
        interactive_focused,
        "new remote tab should focus interactive_focus"
    );
    assert!(
        !input_focused,
        "new remote tab must not focus block input_focus"
    );

    // Simulate an alternate-screen TUI with scroll offset and an incomplete CSI escape sequence
    // before switching away from the remote project.
    panel.update(cx, |p, _| {
        let tab = &mut p.tabs[0];
        tab.interactive_parser
            .advance(&mut tab.interactive_screen, b"\x1b[?1049h\x1b[");
        tab.interactive_state.scroll_offset = 7;
        assert!(tab.interactive_screen.is_alternate_buffer);
    });

    // Switching back to a local project restores MultiBuffer mode (default_display_mode)
    // and fully resets interactive screen/parser/scroll state.
    panel.update(cx, |p, cx| {
        p.set_command_override(None, None, cx);
    });
    cx.run_until_parked();
    panel.update(cx, |p, _| {
        assert!(
            p.tabs
                .iter()
                .all(|t| t.display_mode == TerminalDisplayMode::MultiBuffer
                    && t.command_override.is_none()
                    && !t.interactive_screen.is_alternate_buffer
                    && t.interactive_state.scroll_offset == 0),
            "clearing command_override should restore MultiBuffer mode and reset interactive state"
        );
        // Verify the VTE parser was reset (not stuck mid-CSI from the prior remote session).
        let tab = &mut p.tabs[0];
        tab.interactive_parser
            .advance(&mut tab.interactive_screen, b"ok");
        assert_eq!(tab.interactive_screen.lines[0].cells[0].ch(), 'o');
        assert_eq!(tab.interactive_screen.lines[0].cells[1].ch(), 'k');
    });
}

#[gpui::test]
fn remote_pty_connector_adopts_existing_and_distinguishes_close_kill_from_drop_detach(
    cx: &mut gpui::TestAppContext,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use crate::{InteractivePtyBackend, RemotePtyAdoptSpec, RemotePtyConnector, TerminalOptions};

    #[derive(Debug)]
    struct MockBackend {
        id: String,
        kills: Arc<AtomicUsize>,
        detaches: Arc<AtomicUsize>,
    }

    impl InteractivePtyBackend for MockBackend {
        fn write_bytes(&self, _bytes: &[u8]) {}
        fn resize(&self, _cols: u16, _rows: u16) {}
        fn kill(&self) {
            self.kills.fetch_add(1, Ordering::AcqRel);
        }
        fn detach(&self) {
            self.detaches.fetch_add(1, Ordering::AcqRel);
        }
        fn remote_pty_id(&self) -> Option<String> {
            Some(self.id.clone())
        }
    }

    #[derive(Debug)]
    struct MockConnector {
        opened: Arc<Mutex<Vec<Option<String>>>>,
        kills: Arc<AtomicUsize>,
        detaches: Arc<AtomicUsize>,
    }

    impl RemotePtyConnector for MockConnector {
        fn open_pty(
            &self,
            _cols: u16,
            _rows: u16,
            _shell: Option<&str>,
            existing_pty_id: Option<&str>,
            _event_tx: async_channel::Sender<PtyEvent>,
        ) -> Result<Arc<dyn InteractivePtyBackend>, String> {
            self.opened
                .lock()
                .expect("lock")
                .push(existing_pty_id.map(ToOwned::to_owned));
            let id = existing_pty_id.map_or_else(|| "pty-fresh".to_string(), ToOwned::to_owned);
            Ok(Arc::new(MockBackend {
                id,
                kills: Arc::clone(&self.kills),
                detaches: Arc::clone(&self.detaches),
            }))
        }
    }

    let opened = Arc::new(Mutex::new(Vec::new()));
    let kills = Arc::new(AtomicUsize::new(0));
    let detaches = Arc::new(AtomicUsize::new(0));
    let connector: Arc<dyn RemotePtyConnector> = Arc::new(MockConnector {
        opened: Arc::clone(&opened),
        kills: Arc::clone(&kills),
        detaches: Arc::clone(&detaches),
    });

    let opts = TerminalOptions {
        remote_pty_connector: Some(connector),
        defer_initial_remote_spawn: true,
        display_cwd: Some("air:~/proj".to_string()),
        ..TerminalOptions::default()
    };

    let (panel, mut cx) = cx.add_window_view(|_, cx| {
        TerminalPanel::new_with_options(PathBuf::from("/tmp"), TerminalTheme::default(), opts, cx)
    });
    let cx = &mut cx;
    cx.run_until_parked();

    // Deferred initial spawn must not have opened a shell yet.
    assert!(opened.lock().expect("lock").is_empty());

    // Adopting two pre-existing daemon PTYs reuses the placeholder tab + creates one more.
    panel.update(cx, |p, cx| {
        p.sync_adopted_remote_ptys(
            vec![
                RemotePtyAdoptSpec {
                    pty_id: "pty-1".to_string(),
                    title: Some("server".to_string()),
                },
                RemotePtyAdoptSpec {
                    pty_id: "pty-2".to_string(),
                    title: None,
                },
            ],
            cx,
        );
    });
    cx.run_until_parked();

    assert_eq!(
        *opened.lock().expect("lock"),
        vec![Some("pty-1".to_string()), Some("pty-2".to_string())]
    );
    let (tab1_id, tab_count) = panel.read_with(cx, |p, _| (p.tabs[0].id, p.tabs.len()));
    assert_eq!(tab_count, 2);

    // Calling sync_adopted_remote_ptys again with the same IDs must be idempotent.
    panel.update(cx, |p, cx| {
        p.sync_adopted_remote_ptys(
            vec![RemotePtyAdoptSpec {
                pty_id: "pty-1".to_string(),
                title: None,
            }],
            cx,
        );
    });
    assert_eq!(opened.lock().expect("lock").len(), 2);

    // Explicit tab close must kill the remote PTY (not detach).
    panel.update(cx, |p, cx| p.close_tab(tab1_id, cx));
    assert_eq!(kills.load(Ordering::Acquire), 1);
    assert_eq!(detaches.load(Ordering::Acquire), 0);

    // Dropping the remaining tab (e.g. closing the window) must detach without killing.
    panel.update(cx, |p, _| {
        p.tabs.clear();
    });
    assert_eq!(kills.load(Ordering::Acquire), 1);
    assert_eq!(detaches.load(Ordering::Acquire), 1);
}

#[cfg(not(target_os = "macos"))]
#[gpui::test]
fn non_macos_block_view_ctrl_c_copies_or_clears_and_ctrl_shift_f_propagates(
    cx: &mut gpui::TestAppContext,
) {
    let key_event = |key: &str, ch: Option<&str>, mods: Modifiers| KeyDownEvent {
        keystroke: Keystroke {
            modifiers: mods,
            key: key.to_string(),
            key_char: ch.map(str::to_string),
        },
        is_held: false,
        prefer_character_input: false,
    };

    let mut session = BlockTerminalSession::new_headless(PathBuf::from("."));
    let mut view = BlockViewState {
        input_text: "echo hello".to_owned(),
        selection_anchor: Some(5),
        cursor_pos: 10,
        ..Default::default()
    };

    let ctrl_c = key_event(
        "c",
        None,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    let ctrl_shift_f = key_event(
        "f",
        None,
        Modifiers {
            control: true,
            shift: true,
            ..Default::default()
        },
    );
    let ctrl_f = key_event(
        "f",
        None,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );

    cx.update(|cx| {
        // Idle + active selection: Ctrl+C copies selection without clearing input.
        assert!(view.handle_key_down(&ctrl_c, &mut session, cx));
        assert_eq!(
            cx.read_clipboard(gpui::ClipboardKind::Standard)
                .and_then(|c| c.text()),
            Some("hello".to_owned())
        );
        assert_eq!(view.input_text, "echo hello");

        // Idle + no selection: Ctrl+C clears the input line.
        view.selection_anchor = None;
        assert!(view.handle_key_down(&ctrl_c, &mut session, cx));
        assert_eq!(view.input_text, "");

        // Ctrl+Shift+F must NOT be swallowed by terminal search (reserved for Global Search).
        assert!(!view.handle_key_down(&ctrl_shift_f, &mut session, cx));
        assert!(!view.scroll_state.search_open);

        // Plain Ctrl+F opens terminal search.
        assert!(view.handle_key_down(&ctrl_f, &mut session, cx));
        assert!(view.scroll_state.search_open);
    });
}

#[gpui::test]
fn block_view_delete_primary_and_macos_emacs_shortcuts(cx: &mut TestAppContext) {
    let tmp = TempTestDir::new("emacs_shortcuts");
    let mut session = BlockTerminalSession::new_headless(tmp.path().to_path_buf());
    session.command_history.push("echo old".to_owned());
    let mut view = BlockViewState {
        input_text: "alpha beta\ngamma".to_owned(),
        cursor_pos: 6,
        ..Default::default()
    };

    let press = |view: &mut BlockViewState,
                 session: &mut BlockTerminalSession,
                 spec: &'static str,
                 cx: &mut gpui::App| {
        let ev = KeyDownEvent {
            keystroke: Keystroke::parse(spec).expect("valid keystroke"),
            is_held: false,
            prefer_character_input: false,
        };
        assert!(view.handle_key_down(&ev, session, cx), "unhandled {spec}");
    };

    cx.update(|cx| {
        #[cfg(not(target_os = "macos"))]
        {
            press(&mut view, &mut session, "ctrl-delete", cx);
            assert_eq!(view.input_text, "alpha \ngamma");
        }

        #[cfg(target_os = "macos")]
        {
            press(&mut view, &mut session, "cmd-delete", cx);
            assert_eq!(view.input_text, "alpha \ngamma");
            press(&mut view, &mut session, "ctrl-k", cx);
            assert_eq!(view.input_text, "alpha gamma");
            press(&mut view, &mut session, "ctrl-a", cx);
            assert_eq!(view.cursor_pos, 0);
            press(&mut view, &mut session, "ctrl-e", cx);
            assert_eq!(view.cursor_pos, view.input_text.len());
            press(&mut view, &mut session, "ctrl-b", cx);
            assert_eq!(view.cursor_pos, view.input_text.len() - 1);
            press(&mut view, &mut session, "ctrl-f", cx);
            assert_eq!(view.cursor_pos, view.input_text.len());
            press(&mut view, &mut session, "ctrl-h", cx);
            assert_eq!(view.input_text, "alpha gamm");
            press(&mut view, &mut session, "ctrl-b", cx);
            press(&mut view, &mut session, "ctrl-d", cx);
            assert_eq!(view.input_text, "alpha gam");
            press(&mut view, &mut session, "ctrl-w", cx);
            assert_eq!(view.input_text, "alpha ");
            press(&mut view, &mut session, "ctrl-u", cx);
            assert_eq!(view.input_text, "");
            press(&mut view, &mut session, "ctrl-p", cx);
            assert_eq!(view.input_text, "echo old");
            press(&mut view, &mut session, "ctrl-n", cx);
            assert_eq!(view.input_text, "");
            session.blocks.push(TerminalBlock {
                id: 1,
                command: "cmd".into(),
                working_directory: PathBuf::from("."),
                git_branch: None,
                start_time: Instant::now(),
                end_time: None,
                exit_code: Some(0),
                status: BlockStatus::Success,
                lines: VecDeque::new(),
                version: 0,
                is_collapsed: false,
                is_alternate_buffer: false,
            });
            press(&mut view, &mut session, "ctrl-l", cx);
            assert!(session.blocks.is_empty());
        }
    });
}

#[cfg(windows)]
#[test]
fn windows_conpty_powershell_executes_command_changes_dir_and_emits_osc_9280() {
    use std::time::{Duration, Instant};

    fn drain_until(
        session: &mut BlockTerminalSession,
        timeout: Duration,
        mut pred: impl FnMut(&mut BlockTerminalSession) -> bool,
    ) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            while let Ok(ev) = session.event_rx.try_recv() {
                session.handle_pty_event(ev);
            }
            if pred(session) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    let tmp = TempTestDir::new("conpty_pwsh");
    let root = aera_ui::canonicalize_path(tmp.path()).unwrap_or_else(|_| tmp.path().to_path_buf());
    let sub = root.join("nested_dir");
    std::fs::create_dir_all(&sub).expect("create nested_dir");

    let mut session =
        BlockTerminalSession::new_with_shell(root.clone(), Some("powershell.exe".to_owned()));
    assert!(session.has_pty(), "PTY failed to spawn");
    assert_eq!(session.shell_kind(), ShellKind::Pwsh);

    // Execute a command (queued until init_script finishes and emits the initial prompt marker).
    session.execute("Write-Output 'aera-conpty-ok'");
    assert!(
        drain_until(&mut session, Duration::from_secs(20), |s| {
            s.blocks
                .first()
                .is_some_and(|b| b.status == BlockStatus::Success)
        }),
        "timed out waiting for PowerShell block completion; blocks={:?}, cwd={:?}",
        session.blocks.len(),
        session.current_directory
    );
    assert_eq!(session.blocks[0].exit_code, Some(0));
    assert!(
        session.blocks[0].plain_output().contains("aera-conpty-ok"),
        "unexpected block output: {:?}",
        session.blocks[0].plain_output()
    );
    assert!(
        session
            .current_directory
            .to_string_lossy()
            .eq_ignore_ascii_case(&root.to_string_lossy()),
        "expected cwd {} got {}",
        root.display(),
        session.current_directory.display()
    );

    // Change directory via Set-Location and verify prompt marker updates cwd.
    session.change_directory(&sub);
    assert!(
        drain_until(&mut session, Duration::from_secs(15), |s| {
            s.current_directory
                .to_string_lossy()
                .eq_ignore_ascii_case(&sub.to_string_lossy())
        }),
        "timed out waiting for Set-Location; cwd={}",
        session.current_directory.display()
    );

    // Native PowerShell 5.1 OSC 9280 completion (`[char]27` / `[char]7`).
    let req_id = session
        .request_native_completions("Get-ChildI")
        .expect("shell should be idle and support native completion");
    let mut matched_batch = None;
    assert!(
        drain_until(&mut session, Duration::from_secs(15), |s| {
            for batch in s.take_native_completion_batches() {
                if batch.request_id == req_id {
                    matched_batch = Some(batch);
                    return true;
                }
            }
            false
        }),
        "timed out waiting for PowerShell OSC 9280 completion batch"
    );
    let batch = matched_batch.expect("completion batch");
    assert!(
        batch
            .items
            .iter()
            .any(|item| item.eq_ignore_ascii_case("Get-ChildItem")),
        "expected Get-ChildItem in PowerShell completions, got {:?}",
        batch.items
    );
}
