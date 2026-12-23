//! Login-shell `PATH` discovery and executable resolution for ACP agent launches.
//!
//! When Aera is launched as a GUI application on macOS or Linux (for example from
//! Finder, Dock, or a desktop launcher), the inherited process `PATH` typically
//! omits user-configured tool directories such as Homebrew, `nvm`, `fnm`, `volta`,
//! `mise`, or `asdf`. Without those directories, `npx`-based ACP agents fail with
//! `No such file or directory (os error 2)` — and even if `npx` is resolved to an
//! absolute path, its `#!/usr/bin/env node` shebang still needs `node` on `PATH`.

use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// User-facing error when `npx` cannot be found on `PATH` (including login-shell `PATH`).
pub const NPX_NOT_FOUND_MESSAGE: &str =
    "npx not found — install Node.js or make sure npx is in your PATH.";

#[cfg(unix)]
const PATH_MARKER_START: &str = "__AERA_PATH_START__";
#[cfg(unix)]
const PATH_MARKER_END: &str = "__AERA_PATH_END__";
#[cfg(unix)]
const PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(2500);
#[cfg(unix)]
static LOGIN_SHELL_PATH: std::sync::OnceLock<Option<OsString>> = std::sync::OnceLock::new();

/// Formats a clear install-time error for an `npx`-distributed registry agent.
pub fn npx_install_error(agent_name: &str) -> String {
    format!("Cannot install {agent_name}: {NPX_NOT_FOUND_MESSAGE}")
}

/// Returns `true` when `command` refers to the `npx` launcher by bare name.
pub fn is_npx_command(command: &str) -> bool {
    let trimmed = command.trim();
    if cfg!(windows) {
        trimmed.eq_ignore_ascii_case("npx")
            || trimmed.eq_ignore_ascii_case("npx.cmd")
            || trimmed.eq_ignore_ascii_case("npx.exe")
    } else {
        trimmed == "npx"
    }
}

/// Returns `true` if `command` is a bare executable name (no directory separators).
fn is_bare_command(command: &str) -> bool {
    !command.is_empty() && !command.contains('/') && !command.contains('\\')
}

/// Pre-warms the cached login-shell `PATH` so the first ACP install or launch does not wait.
/// Safe to call from a background thread; no-op on Windows.
pub fn warm_login_shell_path() {
    #[cfg(unix)]
    {
        let _ = login_shell_path();
    }
}

/// Returns the cached `PATH` probed from the user's login shell on Unix, or `None`.
#[cfg(unix)]
pub fn login_shell_path() -> Option<&'static OsStr> {
    LOGIN_SHELL_PATH
        .get_or_init(probe_login_shell_path)
        .as_deref()
}

/// Returns `None` on non-Unix platforms (Windows apps inherit user/system `PATH`).
#[cfg(not(unix))]
pub fn login_shell_path() -> Option<&'static OsStr> {
    None
}

/// Merges `current` and `extra` `PATH` values, preserving order and dropping empty/duplicate entries.
/// Entries in `current` keep precedence so explicit overrides (e.g., terminal `nvm use` or env vars) win.
pub fn merge_paths(current: Option<&OsStr>, extra: Option<&OsStr>) -> Option<OsString> {
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut merged: Vec<PathBuf> = Vec::new();

    for raw in [current, extra].into_iter().flatten() {
        for dir in std::env::split_paths(raw) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            if seen.insert(dir.clone()) {
                merged.push(dir);
            }
        }
    }

    if merged.is_empty() {
        return None;
    }
    std::env::join_paths(merged).ok()
}

/// Resolves a bare executable name inside the given `PATH` string.
pub fn find_executable_in_path(command: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return None;
    }

    #[cfg(windows)]
    {
        if let Some(p) = path {
            let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
            which::which_in(trimmed, Some(p), cwd).ok()
        } else {
            which::which(trimmed).ok()
        }
    }

    #[cfg(not(windows))]
    {
        let search_path = path?;
        for dir in std::env::split_paths(search_path) {
            if dir.as_os_str().is_empty() {
                continue;
            }
            let candidate = dir.join(trimmed);
            if crate::acp_registry::is_executable_file(&candidate) {
                return Some(candidate);
            }
        }
        None
    }
}

fn get_path_env(env: &BTreeMap<String, String>) -> Option<&OsStr> {
    if let Some(val) = env.get("PATH") {
        return Some(OsStr::new(val));
    }
    #[cfg(windows)]
    {
        env.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| OsStr::new(v))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn set_path_env(env: &mut BTreeMap<String, String>, value: String) {
    #[cfg(windows)]
    {
        let existing_keys: Vec<String> = env
            .keys()
            .filter(|k| k.eq_ignore_ascii_case("PATH"))
            .cloned()
            .collect();
        let target_key = existing_keys
            .first()
            .cloned()
            .unwrap_or_else(|| "PATH".to_string());
        for key in existing_keys {
            env.remove(&key);
        }
        env.insert(target_key, value);
    }
    #[cfg(not(windows))]
    {
        env.insert("PATH".to_string(), value);
    }
}

/// Checks whether `command` is available using the current environment merged with the login-shell `PATH`.
pub fn find_executable_with_login_path(
    command: &str,
    env: &BTreeMap<String, String>,
) -> Option<PathBuf> {
    let env_path = get_path_env(env);
    let process_path = std::env::var_os("PATH");
    let current = env_path.or(process_path.as_deref());
    if let Some(found) = find_executable_in_path(command, current) {
        return Some(found);
    }
    let login = login_shell_path()?;
    let merged = merge_paths(current, Some(login))?;
    find_executable_in_path(command, Some(&merged))
}

/// Resolves the command path and injects the merged `PATH` into `env` so spawned subprocesses
/// (such as `npx` calling `#!/usr/bin/env node`) can find companion binaries.
///
/// Returns `Err(NPX_NOT_FOUND_MESSAGE)` if `command` is `npx` and cannot be located.
pub fn resolve_command_and_env(
    command: &str,
    env: &mut BTreeMap<String, String>,
) -> Result<String, String> {
    let env_path = get_path_env(env).map(OsString::from);
    let process_path = std::env::var_os("PATH");
    let current = env_path.as_deref().or(process_path.as_deref());

    let login = if is_bare_command(command)
        && current.is_some_and(|p| find_executable_in_path(command, Some(p)).is_some())
    {
        cached_login_shell_path()
    } else {
        login_shell_path()
    };

    resolve_command_with_paths(command, env, current, login)
}

#[cfg(unix)]
fn cached_login_shell_path() -> Option<&'static OsStr> {
    LOGIN_SHELL_PATH.get().and_then(Option::as_deref)
}

#[cfg(not(unix))]
fn cached_login_shell_path() -> Option<&'static OsStr> {
    None
}

fn resolve_command_with_paths(
    command: &str,
    env: &mut BTreeMap<String, String>,
    current_path: Option<&OsStr>,
    login_path: Option<&OsStr>,
) -> Result<String, String> {
    let merged = merge_paths(current_path, login_path);
    if let Some(ref merged_os) = merged
        && let Some(merged_str) = merged_os.to_str()
    {
        set_path_env(env, merged_str.to_string());
    }

    let trimmed = command.trim();
    if is_bare_command(trimmed) {
        if let Some(resolved) = find_executable_in_path(trimmed, merged.as_deref()) {
            return Ok(resolved.to_string_lossy().into_owned());
        }
        if is_npx_command(trimmed) {
            return Err(NPX_NOT_FOUND_MESSAGE.to_string());
        }
    }

    Ok(command.to_string())
}

#[cfg(unix)]
fn probe_login_shell_path() -> Option<OsString> {
    let shell = std::env::var("SHELL")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/bin/sh".to_string());

    for interactive in [true, false] {
        let args = shell_probe_args(&shell, interactive)?;
        if let Some(stdout) = run_shell_probe(&shell, &args, PROBE_TIMEOUT)
            && let Some(extracted) = extract_marked_path(&stdout)
        {
            return Some(OsString::from(extracted));
        }
    }
    None
}

#[cfg(unix)]
fn shell_probe_args(shell: &str, interactive: bool) -> Option<Vec<&'static str>> {
    let name = std::path::Path::new(shell)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or("");
    let script = match name {
        "fish" => "printf '__AERA_PATH_START__%s__AERA_PATH_END__' (string join ':' $PATH)",
        "zsh" | "bash" | "sh" | "dash" | "ksh" | "mksh" | "ash" => {
            "printf '__AERA_PATH_START__%s__AERA_PATH_END__' \"$PATH\""
        }
        _ => return None,
    };
    if interactive {
        Some(vec!["-l", "-i", "-c", script])
    } else {
        Some(vec!["-l", "-c", script])
    }
}

#[cfg(unix)]
fn extract_marked_path(output: &str) -> Option<String> {
    let end = output.rfind(PATH_MARKER_END)?;
    let before_end = &output[..end];
    let start = before_end.rfind(PATH_MARKER_START)?;
    let value = &before_end[start + PATH_MARKER_START.len()..];
    if value.is_empty() || value.contains(['\0', '\n', '\r']) {
        return None;
    }
    Some(value.to_string())
}

#[cfg(unix)]
fn run_shell_probe(shell: &str, args: &[&str], timeout: std::time::Duration) -> Option<String> {
    use std::io::Read as _;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let mut child = Command::new(shell)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    };

    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                if !status.success() {
                    return None;
                }
                let remaining = deadline.saturating_duration_since(Instant::now());
                let wait = remaining.min(Duration::from_millis(250));
                return rx
                    .recv_timeout(wait)
                    .ok()
                    .map(|bytes| String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    #[test]
    fn merge_paths_preserves_order_and_deduplicates() {
        let current =
            std::env::join_paths([Path::new("/usr/bin"), Path::new("/bin")]).expect("join current");
        let login = std::env::join_paths([
            Path::new("/opt/homebrew/bin"),
            Path::new("/usr/bin"),
            Path::new("/Users/alice/.volta/bin"),
            Path::new(""),
        ])
        .expect("join login");

        let merged = merge_paths(Some(&current), Some(&login)).expect("merged");
        let entries: Vec<PathBuf> = std::env::split_paths(&merged).collect();
        assert_eq!(
            entries,
            vec![
                PathBuf::from("/usr/bin"),
                PathBuf::from("/bin"),
                PathBuf::from("/opt/homebrew/bin"),
                PathBuf::from("/Users/alice/.volta/bin"),
            ]
        );
    }

    #[test]
    fn resolve_command_finds_npx_from_login_path_and_exports_merged_path() {
        let dir = std::env::temp_dir().join(format!("aera-shell-env-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");

        #[cfg(windows)]
        let npx_path = dir.join("npx.cmd");
        #[cfg(not(windows))]
        let npx_path = dir.join("npx");
        std::fs::write(&npx_path, "#!/bin/sh\n").expect("write fake npx");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&npx_path).expect("meta").permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&npx_path, perms).expect("chmod");
        }

        let mut env = BTreeMap::new();
        let current = OsString::from("/nonexistent-current-dir");
        let login = OsString::from(dir.as_os_str());
        let resolved = resolve_command_with_paths("npx", &mut env, Some(&current), Some(&login))
            .expect("should resolve npx from login path");

        assert_eq!(Path::new(&resolved), npx_path.as_path());
        let exported = env.get("PATH").expect("merged PATH exported");
        let dirs: Vec<PathBuf> = std::env::split_paths(exported).collect();
        assert_eq!(
            dirs,
            vec![PathBuf::from("/nonexistent-current-dir"), dir.clone()]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_command_returns_friendly_error_when_npx_missing() {
        let mut env = BTreeMap::new();
        let empty = OsString::from("/definitely-does-not-exist-aera-dir");
        let err = resolve_command_with_paths("npx", &mut env, Some(&empty), None)
            .expect_err("missing npx should return error");
        assert_eq!(err, NPX_NOT_FOUND_MESSAGE);
        assert!(err.contains("npx not found"));
        assert!(err.contains("Node.js"));
    }

    #[test]
    fn resolve_command_preserves_explicit_non_npx_command_when_missing() {
        let mut env = BTreeMap::new();
        let empty = OsString::from("/definitely-does-not-exist-aera-dir");
        let resolved =
            resolve_command_with_paths("some-custom-agent", &mut env, Some(&empty), None)
                .expect("non-npx missing command falls through");
        assert_eq!(resolved, "some-custom-agent");
    }

    #[cfg(unix)]
    #[test]
    fn extract_marked_path_handles_shell_banner_noise_and_rejects_bad_values() {
        let noisy =
            "Welcome banner\n__AERA_PATH_START__/opt/homebrew/bin:/usr/bin__AERA_PATH_END__\nbye\n";
        assert_eq!(
            extract_marked_path(noisy).as_deref(),
            Some("/opt/homebrew/bin:/usr/bin")
        );

        let echoed = "printf '__AERA_PATH_START__%s__AERA_PATH_END__'\n__AERA_PATH_START__/usr/local/bin__AERA_PATH_END__";
        assert_eq!(
            extract_marked_path(echoed).as_deref(),
            Some("/usr/local/bin")
        );

        assert!(extract_marked_path("__AERA_PATH_START____AERA_PATH_END__").is_none());
        assert!(extract_marked_path("__AERA_PATH_START__/a\n/b__AERA_PATH_END__").is_none());
        assert!(extract_marked_path("no markers here").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn shell_probe_args_supports_posix_and_fish_only() {
        assert!(shell_probe_args("/bin/zsh", true).is_some());
        assert!(shell_probe_args("/bin/bash", false).is_some());
        assert!(shell_probe_args("/bin/sh", true).is_some());
        let fish = shell_probe_args("/opt/homebrew/bin/fish", true).expect("fish args");
        assert!(fish.last().is_some_and(|s| s.contains("string join")));
        assert!(shell_probe_args("/bin/tcsh", true).is_none());
    }
}
