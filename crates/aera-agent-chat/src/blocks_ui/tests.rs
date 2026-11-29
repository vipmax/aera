use super::tools::{single_line_header, tool_group_display_title};

#[test]
fn single_line_header_collapses_newlines_and_whitespace() {
    assert_eq!(
        single_line_header("python3 - <<'PY'\nfrom pathlib import Path\n\nroot = Path(\"/a\")\nPY"),
        "python3 - <<'PY' from pathlib import Path root = Path(\"/a\") PY"
    );
    assert_eq!(single_line_header("  \n\t  ls -la \r\n "), "ls -la");
}

#[test]
fn tool_group_title_switches_between_working_and_worked() {
    assert_eq!(
        tool_group_display_title("worked (1 shell, 2 reads)", true),
        "working (1 shell, 2 reads)"
    );
    assert_eq!(
        tool_group_display_title("worked (1 shell, 2 reads)", false),
        "worked (1 shell, 2 reads)"
    );
    assert_eq!(
        tool_group_display_title("working (9 shells)", false),
        "worked (9 shells)"
    );
}
