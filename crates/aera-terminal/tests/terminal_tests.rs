//! Unit tests for `aera-terminal` core logic (screen, ANSI parser, completion).

use std::path::{Path, PathBuf};
use std::time::Instant;

use aera_terminal::ansi::{AnsiOutputParser, BlockLine};
use aera_terminal::block_element::{
    TerminalPoint, TerminalScrollState, TerminalSelection, word_range_at,
};
use aera_terminal::block_session::{
    BlockStatus, BlockTerminalSession, TerminalBlock, Utf8ChunkDecoder,
};
use aera_terminal::block_view::BlockViewState;
use aera_terminal::color::TerminalColor;
use aera_terminal::completion::{CompletionKind, complete};
use aera_terminal::interactive_view::{
    TermMouseButton, TermMouseEventType, encode_key_event, encode_mouse_event,
};
use aera_terminal::pty::PtyEvent;
use aera_terminal::screen::{MouseFormat, TerminalScreen};
use gpui::{KeyDownEvent, Keystroke, Modifiers};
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
        lines: lines.iter().map(|s| BlockLine::from_plain(*s)).collect(),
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
    assert_eq!(&lines[0].raw_text[s0.range.clone()], "X");
    assert!(s0.bold && s0.italic && s0.underline);
    assert_eq!(s0.fg, TerminalColor::Indexed(196));
    assert_eq!(s0.bg, TerminalColor::Indexed(21));

    let s1 = &lines[0].spans[1];
    assert_eq!(&lines[0].raw_text[s1.range.clone()], "Y");
    assert_eq!(s1.fg, TerminalColor::Rgb(10, 20, 30));
    assert_eq!(s1.bg, TerminalColor::Rgb(40, 50, 60));

    let s2 = &lines[0].spans[2];
    assert_eq!(&lines[0].raw_text[s2.range.clone()], "Z");
    assert!(!s2.bold && !s2.italic && !s2.underline);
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
    assert!(!path_items.is_empty());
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
            lines: vec![
                BlockLine::from_plain("first"),
                BlockLine::from_plain(""),
                BlockLine::from_plain("third"),
            ],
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
            lines: vec![BlockLine::from_plain("hidden")],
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
            lines: vec![BlockLine::from_plain("end")],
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
            lines: vec![
                BlockLine::from_plain("Error: first issue"),
                BlockLine::from_plain("ok line"),
            ],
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
            lines: vec![BlockLine::from_plain("error: collapsed")],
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
            lines: vec![BlockLine::from_plain("second ERROR here")],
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
    assert!(state.search_matches.is_empty());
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
        "\r\n{start_marker}\r\n/Users/max/dev/aera\r\n\r\n{prompt_marker}:0:/Users/max/dev/aera\r\n"
    );
    session.handle_pty_event(PtyEvent::Output(pty_output.into_bytes()));

    assert_eq!(session.blocks[0].lines.len(), 1);
    assert_eq!(session.blocks[0].lines[0].raw_text, "/Users/max/dev/aera");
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
        lines: vec![
            BlockLine::from_plain("warning: unused var"),
            BlockLine::from_plain("error: failed here"),
            BlockLine::from_plain("another warning"),
        ],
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
        assert_eq!(cell.ch, ' ');
        assert_eq!(cell.bg, TerminalColor::Indexed(238));
    }

    // BCE on EL (CSI K) fills remaining cells with current background color
    parser.advance(&mut screen, b"\x1b[K");
    assert_eq!(screen.lines[0].cells[9].bg, TerminalColor::Indexed(238));

    // Zero-width variation selector U+FE0F after ⚠ does not advance cursor_x
    parser.advance(&mut screen, "\x1b[2;1H\x1b[0m⚠\u{FE0F} 2".as_bytes());
    assert_eq!(screen.lines[1].cells[0].ch, '⚠');
    assert_eq!(screen.lines[1].cells[1].ch, ' ');
    assert_eq!(screen.lines[1].cells[2].ch, '2');
    assert_eq!(screen.cursor_x, 3);

    // Colon-syntax SGR (ITU T.416) & 4:0 underline off
    parser.advance(&mut screen, b"\x1b[38:2::10:20:30;4:3mA\x1b[4:0mB");
    assert_eq!(screen.lines[1].cells[3].fg, TerminalColor::Rgb(10, 20, 30));
    assert!(screen.lines[1].cells[3].attrs.underline);
    assert!(!screen.lines[1].cells[4].attrs.underline);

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
