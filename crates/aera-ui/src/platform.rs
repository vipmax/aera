//! Cross-platform helpers for paths, keyboard modifiers, shortcut labels, and child processes.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{Action, App, KeyBinding, KeyBindingContextPredicate, Modifiers};

/// Returns the current user's home directory across Unix and Windows.
///
/// On Windows, checks `USERPROFILE`, then `HOME`, then `HOMEDRIVE` + `HOMEPATH`.
/// On Unix, checks `HOME`.
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(profile));
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(home));
        }
        let drive = std::env::var_os("HOMEDRIVE").filter(|v| !v.is_empty())?;
        let path = std::env::var_os("HOMEPATH").filter(|v| !v.is_empty())?;
        let mut combined = OsString::with_capacity(drive.len() + path.len());
        combined.push(drive);
        combined.push(path);
        Some(PathBuf::from(combined))
    }

    #[cfg(not(windows))]
    {
        let _ = OsString::new;
        std::env::var_os("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

/// Returns the current user's home directory as a lossy UTF-8 string.
pub fn home_dir_string() -> Option<String> {
    home_dir().map(|p| p.to_string_lossy().into_owned())
}

/// Canonicalizes `path` while avoiding unnecessary Windows `\\?\` verbatim prefixes.
///
/// # Errors
///
/// Returns any underlying I/O error from canonicalizing `path`.
pub fn canonicalize_path(path: &Path) -> std::io::Result<PathBuf> {
    #[cfg(windows)]
    {
        dunce::canonicalize(path)
    }
    #[cfg(not(windows))]
    {
        std::fs::canonicalize(path)
    }
}

/// Returns `true` if `raw` is `~` or begins with `~/` or `~\`.
#[must_use]
pub fn has_tilde_prefix(raw: &str) -> bool {
    raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\")
}

/// Expands a leading `~`, `~/`, or `~\` against [`home_dir`].
pub fn expand_tilde(raw: &str) -> PathBuf {
    expand_tilde_with_home(raw, home_dir().as_deref())
}

/// Expands a leading `~`, `~/`, or `~\` against an explicit `home` directory.
pub fn expand_tilde_with_home(raw: &str, home: Option<&Path>) -> PathBuf {
    if raw == "~" {
        return home.map_or_else(|| PathBuf::from(raw), Path::to_path_buf);
    }
    if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\"))
        && let Some(home_dir) = home
    {
        return home_dir.join(rest);
    }
    PathBuf::from(raw)
}

/// Replaces a leading `home` prefix in `path` with `~` when aligned on a path boundary.
///
/// Treats `/` and `\` as equivalent separators so Git's forward-slash paths on Windows
/// (`C:/Users/max/...`) still abbreviate against `USERPROFILE` (`C:\Users\max`).
pub fn abbreviate_home_path(path: &str, home: Option<&str>) -> String {
    let Some(home) = home.filter(|h| !h.is_empty()) else {
        return path.to_string();
    };
    let trimmed_home = home.trim_end_matches(['/', '\\']);
    if trimmed_home.is_empty() {
        return path.to_string();
    }
    let Some(rest) = strip_path_prefix(path, trimmed_home) else {
        return path.to_string();
    };
    if rest.is_empty() || rest == "/" || rest == "\\" {
        return "~".to_string();
    }
    if rest.starts_with('/') || rest.starts_with('\\') {
        return format!("~{rest}");
    }
    path.to_string()
}

fn strip_path_prefix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let mut path_bytes = path.as_bytes().iter().copied();
    for (idx, pb) in prefix.as_bytes().iter().copied().enumerate() {
        let ab = path_bytes.next()?;
        let is_drive_letter = idx == 0
            && ab.is_ascii_alphabetic()
            && pb.is_ascii_alphabetic()
            && path.as_bytes().get(1) == Some(&b':')
            && prefix.as_bytes().get(1) == Some(&b':');
        let matched = ab == pb
            || (matches!(ab, b'/' | b'\\') && matches!(pb, b'/' | b'\\'))
            || (is_drive_letter && ab.eq_ignore_ascii_case(&pb));
        if !matched {
            return None;
        }
    }

    path.get(prefix.len()..)
}

/// Returns whether the platform's primary shortcut modifier is pressed
/// (`Cmd` on macOS, `Ctrl` on Windows and Linux).
#[inline]
pub const fn is_primary_modifier(mods: &Modifiers) -> bool {
    #[cfg(target_os = "macos")]
    {
        mods.platform && !mods.control
    }
    #[cfg(not(target_os = "macos"))]
    {
        mods.control && !mods.platform
    }
}

/// Returns whether the platform's primary shortcut modifier is pressed without `Alt` or `Shift`.
#[inline]
pub const fn is_primary_modifier_only(mods: &Modifiers) -> bool {
    is_primary_modifier(mods) && !mods.alt && !mods.shift
}

/// Returns whether the platform's word-navigation modifier is pressed
/// (`Option`/`Alt` on macOS, `Ctrl` on Windows and Linux).
#[inline]
pub const fn is_word_modifier(mods: &Modifiers) -> bool {
    #[cfg(target_os = "macos")]
    {
        mods.alt && !mods.control && !mods.platform
    }
    #[cfg(not(target_os = "macos"))]
    {
        mods.control && !mods.alt && !mods.platform
    }
}

/// Keystroke modifier prefix for [`gpui::KeyBinding`] and test keystroke simulation
/// (`"cmd"` on macOS, `"ctrl"` on Windows and Linux).
pub const fn primary_keystroke_modifier() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "cmd"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "ctrl"
    }
}

/// Keystroke word-navigation modifier prefix (`"alt"` on macOS, `"ctrl"` on Windows and Linux).
pub const fn word_keystroke_modifier() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "alt"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "ctrl"
    }
}

/// Formats a keystroke string for [`gpui::TestAppContext::simulate_keystrokes`] using the
/// current platform's primary modifier (`cmd-<suffix>` on macOS, `ctrl-<suffix>` elsewhere).
pub fn primary_keystroke(suffix: &str) -> String {
    format!("{}-{suffix}", primary_keystroke_modifier())
}

/// Adapts a whitespace-separated macOS test keystroke sequence (`cmd-*`, word `alt-*`)
/// to the active platform's shortcuts for cross-platform GPUI UI tests.
pub fn adapt_test_keystrokes(keystrokes: &str) -> String {
    #[cfg(target_os = "macos")]
    {
        keystrokes.to_string()
    }
    #[cfg(not(target_os = "macos"))]
    {
        keystrokes
            .split_whitespace()
            .map(|stroke| {
                if stroke == "alt-enter" {
                    stroke.to_string()
                } else if stroke == "cmd-backspace" {
                    "shift-home backspace".to_string()
                } else if let Some(rest) = stroke.strip_prefix("cmd-") {
                    format!("ctrl-{rest}")
                } else if let Some(rest) = stroke.strip_prefix("alt-") {
                    format!("ctrl-{rest}")
                } else {
                    stroke.to_string()
                }
            })
            .collect::<Vec<_>>()
            .join(" ")
    }
}

/// Formats a UI shortcut label (`⌘C` on macOS, `Ctrl+C` elsewhere).
pub const fn primary_shortcut_symbol() -> &'static str {
    #[cfg(target_os = "macos")]
    {
        "⌘"
    }
    #[cfg(not(target_os = "macos"))]
    {
        "Ctrl+"
    }
}

/// Constructs a compile-time `&'static str` UI shortcut label for the active platform.
///
/// - `shortcut_label!("C")` -> `"⌘C"` on macOS, `"Ctrl+C"` elsewhere.
/// - `shortcut_label!(shift + "V")` -> `"⇧⌘V"` on macOS, `"Ctrl+Shift+V"` elsewhere.
#[macro_export]
macro_rules! shortcut_label {
    (shift + $key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("⇧⌘", $key)
        } else {
            concat!("Ctrl+Shift+", $key)
        }
    };
    ($key:literal) => {
        if cfg!(target_os = "macos") {
            concat!("⌘", $key)
        } else {
            concat!("Ctrl+", $key)
        }
    };
}

/// Builds a [`gpui::KeyBinding`] resolving GPUI's `secondary-` alias (`cmd` on macOS, `ctrl` elsewhere).
///
/// # Panics
///
/// Panics if `keystrokes` or `context` cannot be parsed (same contract as [`KeyBinding::new`]).
pub fn key_binding<A: Action>(
    cx: &App,
    keystrokes: &'static str,
    action: A,
    context: Option<&str>,
) -> KeyBinding {
    let context_predicate = context.map(|ctx| {
        Rc::new(
            KeyBindingContextPredicate::parse(ctx)
                .unwrap_or_else(|err| panic!("invalid keybinding context {ctx:?}: {err}")),
        )
    });
    KeyBinding::load(
        keystrokes,
        Box::new(action),
        context_predicate,
        false,
        None,
        cx,
    )
    .unwrap_or_else(|err| panic!("invalid keystroke {keystrokes:?}: {err}"))
}

/// Prevents background console subprocesses (`git`, `ssh`, `gh`, etc.) from flashing a
/// visible console window on Windows. No-op on non-Windows platforms.
#[inline]
pub fn hide_console_window(cmd: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_tilde_handles_posix_and_windows_separators() {
        let home = Path::new("/users/demo");
        assert_eq!(expand_tilde_with_home("~", Some(home)), home);
        assert_eq!(
            expand_tilde_with_home("~/dev/aera", Some(home)),
            home.join("dev/aera")
        );
        assert_eq!(
            expand_tilde_with_home("~\\dev\\aera", Some(home)),
            home.join("dev\\aera")
        );
        assert_eq!(
            expand_tilde_with_home("/other/path", Some(home)),
            PathBuf::from("/other/path")
        );
    }

    #[test]
    fn abbreviate_home_path_respects_boundaries() {
        assert_eq!(
            abbreviate_home_path("/Users/max/dev/aera", Some("/Users/max")),
            "~/dev/aera"
        );
        assert_eq!(
            abbreviate_home_path("/Users/max2/dev/aera", Some("/Users/max")),
            "/Users/max2/dev/aera"
        );
        assert_eq!(
            abbreviate_home_path(r"C:\Users\max\dev\aera", Some(r"C:\Users\max")),
            r"~\dev\aera"
        );
        assert_eq!(
            abbreviate_home_path(r"C:\Users\max", Some(r"C:\Users\max\")),
            "~"
        );
        assert_eq!(
            abbreviate_home_path("c:/Users/max/dev/aera", Some(r"C:\Users\max")),
            "~/dev/aera"
        );
        assert_eq!(
            abbreviate_home_path("C:/Users/max/", Some(r"C:\Users\max")),
            "~"
        );
        assert!(has_tilde_prefix("~"));
        assert!(has_tilde_prefix("~/dev"));
        assert!(has_tilde_prefix(r"~\dev"));
        assert!(!has_tilde_prefix("~other"));
    }

    #[test]
    fn canonicalize_path_resolves_temp_dir_without_windows_verbatim_prefix() {
        let dir = std::env::temp_dir();
        let canonical = canonicalize_path(&dir).expect("canonicalize temp_dir");
        assert!(canonical.is_dir());
        #[cfg(windows)]
        assert!(
            !canonical.to_string_lossy().starts_with(r"\\?\"),
            "canonicalize_path must strip Windows verbatim prefix: {}",
            canonical.display()
        );
    }
}
