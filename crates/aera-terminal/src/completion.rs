//! Fast cross-platform command, project, path, and native shell completion engine.

use std::collections::HashSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Once, OnceLock, RwLock};
use std::time::{Duration, Instant};

use crate::shell::ShellKind;

pub const MAX_SUGGESTIONS: usize = 8;
const PATH_CACHE_TTL: Duration = Duration::from_secs(60);

/// Semantic category of a completion candidate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Command,
    Subcommand,
    Flag,
    GitBranch,
    Script,
    Directory,
    File,
    History,
}

impl CompletionKind {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Command => "cmd",
            Self::Subcommand => "sub",
            Self::Flag => "flag",
            Self::GitBranch => "git",
            Self::Script => "run",
            Self::Directory => "dir",
            Self::File => "file",
            Self::History => "hist",
        }
    }
}

/// Ordered match quality used to rank completion candidates from strongest to weakest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MatchRank {
    Exact,
    Prefix,
    WordBoundary,
    Substring,
    Fuzzy(u16),
}

/// Single completion item displayed in the suggestion card and inserted on acceptance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub insert_text: String,
    pub kind: CompletionKind,
    pub detail: Option<String>,
}

/// Full completion computation output including replacement range and common prefix.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CompletionResult {
    pub items: Vec<CompletionItem>,
    pub replace_from: usize,
    pub replace_to: usize,
    pub longest_common_prefix: Option<String>,
}

/// Parsed command segment tokens and replacement span around the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionContext {
    pub tokens: Vec<String>,
    pub active_index: usize,
    pub active_token: String,
    pub replace_from: usize,
    pub replace_to: usize,
}

#[derive(Clone, Debug)]
struct ScoredItem {
    rank: MatchRank,
    source_order: u8,
    item: CompletionItem,
}

#[derive(Default)]
struct PathCommandCache {
    last_path_env: Option<OsString>,
    last_refresh: Option<Instant>,
    commands: Vec<String>,
}

static PATH_CACHE: OnceLock<RwLock<PathCommandCache>> = OnceLock::new();
static WARM_PATH_ONCE: Once = Once::new();

/// Pre-warms the `$PATH` executable cache on a background thread so typing never stalls.
pub fn warm_path_cache_async() {
    WARM_PATH_ONCE.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("aera-term-path-cache".to_owned())
            .spawn(|| {
                let _ = cached_path_commands();
            });
    });
}

fn path_cache_lock() -> &'static RwLock<PathCommandCache> {
    PATH_CACHE.get_or_init(|| RwLock::new(PathCommandCache::default()))
}

fn cached_path_commands() -> Vec<String> {
    let current_path = std::env::var_os("PATH");
    if let Ok(guard) = path_cache_lock().read()
        && guard.last_path_env == current_path
        && guard
            .last_refresh
            .is_some_and(|ts| ts.elapsed() < PATH_CACHE_TTL)
    {
        return guard.commands.clone();
    }

    let commands = scan_path_executables(current_path.as_ref());
    if let Ok(mut guard) = path_cache_lock().write() {
        guard.last_path_env = current_path;
        guard.last_refresh = Some(Instant::now());
        guard.commands.clone_from(&commands);
    }
    commands
}

fn scan_path_executables(path_var: Option<&OsString>) -> Vec<String> {
    let Some(raw_path) = path_var else {
        return Vec::new();
    };

    #[cfg(windows)]
    let pathext = windows_pathext();

    let mut seen = HashSet::new();
    let mut cmds = Vec::new();
    for dir in std::env::split_paths(raw_path) {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if name.starts_with('.') {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.is_dir() {
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                if meta.permissions().mode() & 0o111 == 0 {
                    continue;
                }
                if seen.insert(name.to_owned()) {
                    cmds.push(name.to_owned());
                }
            }
            #[cfg(windows)]
            {
                let Some(clean_name) = windows_executable_stem(name, &pathext) else {
                    continue;
                };
                if seen.insert(clean_name.clone()) {
                    cmds.push(clean_name);
                }
            }
            #[cfg(not(any(unix, windows)))]
            {
                if seen.insert(name.to_owned()) {
                    cmds.push(name.to_owned());
                }
            }
        }
    }
    cmds.sort_unstable();
    cmds
}

#[cfg(windows)]
fn windows_pathext() -> Vec<String> {
    let raw = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD;.PS1".to_owned());
    raw.split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

#[cfg(windows)]
fn windows_executable_stem(name: &str, pathext: &[String]) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    for ext in pathext {
        if let Some(stem) = lower.strip_suffix(ext.as_str()) {
            let keep_len = name.len().saturating_sub(ext.len());
            if !stem.is_empty() {
                return Some(name[..keep_len].to_owned());
            }
        }
    }
    None
}

const SHELL_BUILTINS: &[(&str, &str)] = &[
    ("alias", "Define shell alias"),
    ("bg", "Resume job in background"),
    ("cd", "Change working directory"),
    ("clear", "Clear terminal blocks"),
    ("echo", "Print arguments to stdout"),
    ("env", "Run command in modified environment"),
    ("eval", "Evaluate shell string"),
    ("exec", "Replace shell with command"),
    ("exit", "Exit current shell"),
    ("export", "Set environment variable"),
    ("fg", "Bring job to foreground"),
    ("history", "Show command history"),
    ("jobs", "List active jobs"),
    ("kill", "Send signal to process"),
    ("printf", "Format and print data"),
    ("pwd", "Print working directory"),
    ("set", "Set shell options"),
    ("source", "Execute commands from file"),
    ("true", "Return exit status 0"),
    ("false", "Return exit status 1"),
    ("type", "Describe command resolution"),
    ("unset", "Remove variable or function"),
    ("which", "Locate executable in PATH"),
];

const COMMON_COMMANDS: &[(&str, &str)] = &[
    ("git", "Distributed version control"),
    ("cargo", "Rust package manager"),
    ("rustc", "Rust compiler"),
    ("rustup", "Rust toolchain manager"),
    ("swift", "Swift compiler and package manager"),
    ("just", "Command runner"),
    ("npm", "Node package manager"),
    ("pnpm", "Fast package manager"),
    ("yarn", "JavaScript package manager"),
    ("bun", "All-in-one JavaScript runtime"),
    ("python3", "Python interpreter"),
    ("docker", "Container CLI"),
    ("kubectl", "Kubernetes CLI"),
    ("ls", "List directory contents"),
    ("cd", "Change working directory"),
    ("pwd", "Print working directory"),
    ("cat", "Concatenate and print files"),
    ("bat", "Syntax-highlighted cat"),
    ("rg", "Ripgrep text search"),
    ("fd", "Fast file finder"),
    ("fzf", "Fuzzy finder"),
    ("grep", "Pattern searcher"),
    ("find", "Walk a file hierarchy"),
    ("mkdir", "Make directories"),
    ("rm", "Remove files or directories"),
    ("cp", "Copy files"),
    ("mv", "Move files"),
    ("touch", "Create or update file timestamps"),
    ("curl", "Transfer data from or to a server"),
    ("ssh", "OpenSSH remote login"),
    ("open", "Open files or URLs"),
    ("brew", "macOS/Linux package manager"),
    ("clear", "Clear terminal blocks"),
];

const GIT_SUBCOMMANDS: &[(&str, &str)] = &[
    ("status", "Show working tree status"),
    ("diff", "Show changes between commits"),
    ("log", "Show commit logs"),
    ("show", "Show various types of objects"),
    ("add", "Add file contents to index"),
    ("commit", "Record changes to the repository"),
    ("checkout", "Switch branches or restore files"),
    ("switch", "Switch branches"),
    ("restore", "Restore working tree files"),
    ("branch", "List, create, or delete branches"),
    ("merge", "Join development histories"),
    ("rebase", "Reapply commits on top of another base"),
    ("cherry-pick", "Apply changes by existing commits"),
    ("pull", "Fetch and integrate with remote"),
    ("push", "Update remote refs"),
    ("fetch", "Download objects and refs"),
    ("stash", "Stash changes in working directory"),
    ("reset", "Reset current HEAD"),
    ("tag", "Create, list, or delete tags"),
    ("worktree", "Manage multiple working trees"),
    ("clone", "Clone a repository"),
    ("init", "Create an empty Git repository"),
];

const CARGO_SUBCOMMANDS: &[(&str, &str)] = &[
    ("check", "Analyze the current package"),
    ("build", "Compile the current package"),
    ("test", "Execute unit and integration tests"),
    ("run", "Run a binary or example"),
    ("clippy", "Catch common mistakes and lints"),
    ("fmt", "Format all bin and lib files"),
    ("bench", "Execute benchmarks"),
    ("doc", "Build package documentation"),
    ("add", "Add dependencies to Cargo.toml"),
    ("remove", "Remove dependencies from Cargo.toml"),
    ("clean", "Remove target artifacts"),
    ("update", "Update dependencies in Cargo.lock"),
];

const SWIFT_SUBCOMMANDS: &[(&str, &str)] = &[
    ("build", "Build sources into binary products"),
    ("test", "Build and run tests"),
    ("run", "Build and run an executable product"),
    ("package", "Perform operations on Swift packages"),
];

/// Computes up to [`MAX_SUGGESTIONS`] completions at the end of `input` (convenience wrapper).
#[cfg(test)]
pub fn complete(input: &str, cwd: &Path, history: &[String]) -> (Vec<CompletionItem>, usize) {
    let result = complete_at(input, input.len(), cwd, history, ShellKind::default());
    (result.items, result.replace_from)
}

/// Computes local completions for `input` at byte offset `cursor_pos` using `shell` dialect.
pub fn complete_at(
    input: &str,
    cursor_pos: usize,
    cwd: &Path,
    history: &[String],
    shell: ShellKind,
) -> CompletionResult {
    let cursor = clamp_to_char_boundary(input, cursor_pos.min(input.len()));
    let prefix_slice = &input[..cursor];
    if prefix_slice.trim().is_empty() {
        return CompletionResult {
            items: Vec::new(),
            replace_from: cursor,
            replace_to: cursor,
            longest_common_prefix: None,
        };
    }

    let ctx = parse_completion_context(input, cursor, shell);
    let mut scored: Vec<ScoredItem> = Vec::new();
    let mut seen_insert: HashSet<String> = HashSet::new();

    if ctx.active_index == 0 {
        collect_command_completions(&ctx, input, history, &mut seen_insert, &mut scored);
    } else {
        collect_argument_completions(&ctx, cwd, shell, &mut seen_insert, &mut scored);
    }

    sort_and_finalize(scored, ctx.replace_from, ctx.replace_to)
}

/// Converts raw native shell completion strings (`OSC 9280`) into ranked UI items and LCP.
pub fn native_matches_to_result(
    matches: Vec<String>,
    input: &str,
    cursor_pos: usize,
    cwd: &Path,
    shell: ShellKind,
) -> CompletionResult {
    let cursor = clamp_to_char_boundary(input, cursor_pos.min(input.len()));
    let ctx = parse_completion_context(input, cursor, shell);
    let mut seen = HashSet::new();
    let mut items = Vec::with_capacity(matches.len());

    for raw in matches {
        let trimmed = raw.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }
        let has_dir_suffix = trimmed.ends_with('/') || trimmed.ends_with('\\');
        let is_dir = has_dir_suffix || cwd.join(trimmed).is_dir();
        let kind = if trimmed.starts_with('-') {
            CompletionKind::Flag
        } else if is_dir {
            CompletionKind::Directory
        } else {
            CompletionKind::Subcommand
        };

        let label = if is_dir && !has_dir_suffix {
            format!("{trimmed}/")
        } else {
            trimmed.to_owned()
        };

        let escaped = shell.escape_path(&label);
        let insert_text = if is_dir || escaped.ends_with('=') || escaped.ends_with('/') {
            escaped
        } else {
            format!("{escaped} ")
        };

        if seen.insert(insert_text.clone()) {
            items.push(CompletionItem {
                label,
                insert_text,
                kind,
                detail: Some("shell".to_owned()),
            });
        }
    }

    let lcp = compute_longest_common_prefix(&items);
    items.truncate(MAX_SUGGESTIONS);
    CompletionResult {
        items,
        replace_from: ctx.replace_from,
        replace_to: ctx.replace_to,
        longest_common_prefix: lcp,
    }
}

/// Parses command segment after `;`, `&&`, `||`, or `|` respecting quotes and escapes.
pub fn parse_completion_context(
    input: &str,
    cursor_pos: usize,
    shell: ShellKind,
) -> CompletionContext {
    let clamped = clamp_to_char_boundary(input, cursor_pos.min(input.len()));
    let prefix_text = &input[..clamped];

    // Find start of active command segment after last unquoted `;`, `&&`, `||`, `|`.
    let mut segment_start = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let bytes = prefix_text.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if b == b'\\' && !in_single && shell != ShellKind::Pwsh {
            escaped = true;
            i += 1;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            if b == b';' {
                segment_start = i + 1;
            } else if b == b'|' {
                if i + 1 < bytes.len() && bytes[i + 1] == b'|' {
                    segment_start = i + 2;
                    i += 2;
                    continue;
                }
                segment_start = i + 1;
            } else if b == b'&' && i + 1 < bytes.len() && bytes[i + 1] == b'&' {
                segment_start = i + 2;
                i += 2;
                continue;
            }
        }
        i += 1;
    }

    let segment = &prefix_text[segment_start..];
    let mut tokens = Vec::new();
    let mut current_token = String::new();
    let mut token_start_in_seg = 0usize;
    let mut has_started_token = false;
    in_single = false;
    in_double = false;
    escaped = false;

    for (rel_idx, ch) in segment.char_indices() {
        if escaped {
            current_token.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' && !in_single && shell != ShellKind::Pwsh {
            if !has_started_token {
                token_start_in_seg = rel_idx;
                has_started_token = true;
            }
            escaped = true;
            continue;
        }
        if ch == '\'' && !in_double {
            if !has_started_token {
                token_start_in_seg = rel_idx;
                has_started_token = true;
            }
            in_single = !in_single;
            continue;
        }
        if ch == '"' && !in_single {
            if !has_started_token {
                token_start_in_seg = rel_idx;
                has_started_token = true;
            }
            in_double = !in_double;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if has_started_token {
                tokens.push(std::mem::take(&mut current_token));
                has_started_token = false;
            }
            token_start_in_seg = rel_idx + ch.len_utf8();
        } else {
            if !has_started_token {
                token_start_in_seg = rel_idx;
                has_started_token = true;
            }
            current_token.push(ch);
        }
    }

    if has_started_token {
        let replace_from = segment_start + token_start_in_seg;
        let active_token = current_token.clone();
        tokens.push(current_token);
        let active_index = tokens.len() - 1;
        CompletionContext {
            tokens,
            active_index,
            active_token,
            replace_from,
            replace_to: clamped,
        }
    } else {
        let active_index = tokens.len();
        CompletionContext {
            tokens,
            active_index,
            active_token: String::new(),
            replace_from: clamped,
            replace_to: clamped,
        }
    }
}

fn collect_command_completions(
    ctx: &CompletionContext,
    full_input: &str,
    history: &[String],
    seen: &mut HashSet<String>,
    out: &mut Vec<ScoredItem>,
) {
    let query = &ctx.active_token;

    // 1. Recent command history (up to 2 strongest prefix matches on full input).
    let mut hist_count = 0usize;
    for cmd in history.iter().rev() {
        if cmd != full_input
            && let Some(rank) = match_rank(cmd, full_input)
            && rank <= MatchRank::Prefix
            && seen.insert(cmd.clone())
        {
            out.push(ScoredItem {
                rank,
                source_order: 0,
                item: CompletionItem {
                    label: cmd.clone(),
                    insert_text: cmd.clone(),
                    kind: CompletionKind::History,
                    detail: Some("history".to_owned()),
                },
            });
            hist_count += 1;
            if hist_count >= 2 {
                break;
            }
        }
    }

    // 2. Shell builtins & curated common commands (carry helpful descriptions).
    for &(cmd, desc) in COMMON_COMMANDS.iter().chain(SHELL_BUILTINS.iter()) {
        if let Some(rank) = match_rank(cmd, query)
            && seen.insert(cmd.to_owned())
        {
            out.push(ScoredItem {
                rank,
                source_order: 1,
                item: CompletionItem {
                    label: cmd.to_owned(),
                    insert_text: cmd.to_owned(),
                    kind: CompletionKind::Command,
                    detail: Some(desc.to_owned()),
                },
            });
        }
    }

    // 3. Cached `$PATH` executables.
    for cmd in cached_path_commands() {
        if let Some(rank) = match_rank(&cmd, query)
            && seen.insert(cmd.clone())
        {
            out.push(ScoredItem {
                rank,
                source_order: 2,
                item: CompletionItem {
                    label: cmd.clone(),
                    insert_text: cmd,
                    kind: CompletionKind::Command,
                    detail: None,
                },
            });
        }
    }
}

fn collect_argument_completions(
    ctx: &CompletionContext,
    cwd: &Path,
    shell: ShellKind,
    seen: &mut HashSet<String>,
    out: &mut Vec<ScoredItem>,
) {
    let cmd = ctx.tokens.first().map_or("", String::as_str);
    let cmd_base = cmd.rsplit(['/', '\\']).next().unwrap_or(cmd);
    let arg_idx = ctx.active_index;
    let query = &ctx.active_token;

    match cmd_base {
        "git" => {
            if arg_idx == 1 {
                collect_static_subcommands(
                    GIT_SUBCOMMANDS,
                    query,
                    CompletionKind::Subcommand,
                    seen,
                    out,
                );
            } else if let Some(sub) = ctx.tokens.get(1).map(String::as_str)
                && matches!(
                    sub,
                    "checkout"
                        | "switch"
                        | "branch"
                        | "merge"
                        | "rebase"
                        | "reset"
                        | "cherry-pick"
                        | "diff"
                        | "log"
                        | "push"
                )
            {
                collect_git_branches(query, cwd, seen, out);
            }
        }
        "cargo" if arg_idx == 1 => {
            collect_static_subcommands(
                CARGO_SUBCOMMANDS,
                query,
                CompletionKind::Subcommand,
                seen,
                out,
            );
        }
        "swift" if arg_idx == 1 => {
            collect_static_subcommands(
                SWIFT_SUBCOMMANDS,
                query,
                CompletionKind::Subcommand,
                seen,
                out,
            );
        }
        "just" if arg_idx == 1 => {
            collect_just_recipes(query, cwd, seen, out);
        }
        "npm" | "pnpm" | "yarn" | "bun" => {
            let is_script_pos = arg_idx == 1
                || (arg_idx == 2 && ctx.tokens.get(1).map(String::as_str) == Some("run"));
            if is_script_pos {
                collect_npm_scripts(query, cwd, seen, out);
            }
        }
        _ => {}
    }

    let dirs_only = cmd_base == "cd";
    collect_path_completions(query, cwd, dirs_only, shell, seen, out);
}

fn collect_static_subcommands(
    list: &[(&str, &str)],
    query: &str,
    kind: CompletionKind,
    seen: &mut HashSet<String>,
    out: &mut Vec<ScoredItem>,
) {
    for &(sub, desc) in list {
        if let Some(rank) = match_rank(sub, query)
            && seen.insert(sub.to_owned())
        {
            out.push(ScoredItem {
                rank,
                source_order: 1,
                item: CompletionItem {
                    label: sub.to_owned(),
                    insert_text: sub.to_owned(),
                    kind,
                    detail: Some(desc.to_owned()),
                },
            });
        }
    }
}

fn collect_git_branches(
    query: &str,
    cwd: &Path,
    seen: &mut HashSet<String>,
    out: &mut Vec<ScoredItem>,
) {
    let Some(common_dir) = resolve_git_common_dir(cwd) else {
        return;
    };
    let mut branches = Vec::new();
    let heads_dir = common_dir.join("refs/heads");
    collect_ref_files_recursive(&heads_dir, "", &mut branches);

    let packed = common_dir.join("packed-refs");
    if let Ok(content) = std::fs::read_to_string(packed) {
        for line in content.lines() {
            if line.starts_with('#') || line.starts_with('^') {
                continue;
            }
            if let Some((_, ref_name)) = line.split_once(' ')
                && let Some(branch) = ref_name.trim().strip_prefix("refs/heads/")
                && !branches.iter().any(|b| b == branch)
            {
                branches.push(branch.to_owned());
            }
        }
    }

    for branch in branches {
        if let Some(rank) = match_rank(&branch, query)
            && seen.insert(branch.clone())
        {
            out.push(ScoredItem {
                rank,
                source_order: 1,
                item: CompletionItem {
                    label: branch.clone(),
                    insert_text: branch,
                    kind: CompletionKind::GitBranch,
                    detail: Some("git branch".to_owned()),
                },
            });
        }
    }
}

fn resolve_git_common_dir(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return Some(dot_git);
        }
        if dot_git.is_file()
            && let Ok(text) = std::fs::read_to_string(&dot_git)
            && let Some(gitdir_raw) = text.trim().strip_prefix("gitdir:")
        {
            let gitdir_path = Path::new(gitdir_raw.trim());
            let resolved = if gitdir_path.is_absolute() {
                gitdir_path.to_path_buf()
            } else {
                dir.join(gitdir_path)
            };
            let commondir_file = resolved.join("commondir");
            if let Ok(common_rel) = std::fs::read_to_string(commondir_file) {
                let common = common_rel.trim();
                let common_path = Path::new(common);
                return Some(if common_path.is_absolute() {
                    common_path.to_path_buf()
                } else {
                    resolved.join(common_path)
                });
            }
            return Some(resolved);
        }
        cur = dir.parent();
    }
    None
}

fn collect_ref_files_recursive(dir: &Path, prefix: &str, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let next = if prefix.is_empty() {
            name_str.to_owned()
        } else {
            format!("{prefix}/{name_str}")
        };
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_dir() {
            collect_ref_files_recursive(&entry.path(), &next, out);
        } else if ft.is_file() {
            out.push(next);
        }
    }
}

fn collect_just_recipes(
    query: &str,
    cwd: &Path,
    seen: &mut HashSet<String>,
    out: &mut Vec<ScoredItem>,
) {
    let content = ["justfile", "Justfile", ".justfile"]
        .iter()
        .find_map(|name| std::fs::read_to_string(cwd.join(name)).ok());
    let Some(content) = content else {
        return;
    };

    for line in content.lines() {
        if line.starts_with(char::is_whitespace) || line.is_empty() {
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with('#')
            || trimmed.starts_with('[')
            || trimmed.starts_with("alias ")
            || trimmed.starts_with("export ")
            || trimmed.starts_with("set ")
        {
            continue;
        }
        let Some((lhs, _rhs)) = trimmed.split_once(':') else {
            continue;
        };
        if lhs.contains(":=") || lhs.ends_with(':') {
            continue;
        }
        let recipe = lhs
            .trim_start_matches('@')
            .split_whitespace()
            .next()
            .unwrap_or("");
        if recipe.is_empty()
            || !recipe
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        {
            continue;
        }
        if let Some(rank) = match_rank(recipe, query)
            && seen.insert(recipe.to_owned())
        {
            out.push(ScoredItem {
                rank,
                source_order: 1,
                item: CompletionItem {
                    label: recipe.to_owned(),
                    insert_text: recipe.to_owned(),
                    kind: CompletionKind::Script,
                    detail: Some("just recipe".to_owned()),
                },
            });
        }
    }
}

fn collect_npm_scripts(
    query: &str,
    cwd: &Path,
    seen: &mut HashSet<String>,
    out: &mut Vec<ScoredItem>,
) {
    let Ok(content) = std::fs::read_to_string(cwd.join("package.json")) else {
        return;
    };
    for (script_name, script_cmd) in extract_package_json_scripts(&content) {
        if let Some(rank) = match_rank(&script_name, query)
            && seen.insert(script_name.clone())
        {
            out.push(ScoredItem {
                rank,
                source_order: 1,
                item: CompletionItem {
                    label: script_name.clone(),
                    insert_text: script_name,
                    kind: CompletionKind::Script,
                    detail: Some(script_cmd),
                },
            });
        }
    }
}

/// Lightweight zero-dependency extractor for top-level `"scripts": { "k": "v" }` in `package.json`.
fn extract_package_json_scripts(json: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let Some(scripts_pos) = json.find("\"scripts\"") else {
        return out;
    };
    let rest = &json[scripts_pos + "\"scripts\"".len()..];
    let Some(brace_pos) = rest.find('{') else {
        return out;
    };
    let bytes = rest.as_bytes();
    let mut i = brace_pos + 1;
    let mut depth = 1usize;

    while i < bytes.len() && depth > 0 {
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth -= 1;
                i += 1;
            }
            b'"' if depth == 1 => {
                let Some((key, after_key)) = parse_json_string(rest, i) else {
                    break;
                };
                let mut j = after_key;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b':' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    if j < bytes.len()
                        && bytes[j] == b'"'
                        && let Some((val, after_val)) = parse_json_string(rest, j)
                    {
                        out.push((key, val));
                        i = after_val;
                        continue;
                    }
                }
                i = after_key;
            }
            b'"' => {
                if let Some((_, after)) = parse_json_string(rest, i) {
                    i = after;
                } else {
                    break;
                }
            }
            _ => i += 1,
        }
    }
    out
}

fn parse_json_string(src: &str, start_quote: usize) -> Option<(String, usize)> {
    let mut out = String::new();
    let mut escaped = false;
    for (rel, ch) in src[start_quote + 1..].char_indices() {
        if escaped {
            out.push(match ch {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                other => other,
            });
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            return Some((out, start_quote + 1 + rel + 1));
        }
        out.push(ch);
    }
    None
}

fn collect_path_completions(
    token: &str,
    cwd: &Path,
    dirs_only: bool,
    shell: ShellKind,
    seen: &mut HashSet<String>,
    out: &mut Vec<ScoredItem>,
) {
    let sep_idx = token.rfind(['/', '\\']);
    let (dir_part, name_prefix) = match sep_idx {
        Some(idx) => (&token[..=idx], &token[idx + 1..]),
        None => ("", token),
    };

    let search_dir = if dir_part.is_empty() {
        cwd.to_path_buf()
    } else if let Some(rest) = dir_part
        .strip_prefix("~/")
        .or_else(|| dir_part.strip_prefix("~\\"))
    {
        let Some(home) = home_dir() else {
            return;
        };
        home.join(rest)
    } else if dir_part == "~" {
        let Some(home) = home_dir() else {
            return;
        };
        home
    } else {
        let dir_path = Path::new(dir_part);
        if dir_path.is_absolute() {
            dir_path.to_path_buf()
        } else {
            cwd.join(dir_path)
        }
    };

    let Ok(entries) = std::fs::read_dir(&search_dir) else {
        return;
    };

    for entry in entries.filter_map(Result::ok) {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.starts_with('.') && !name_prefix.starts_with('.') {
            continue;
        }
        let Some(rank) = match_rank(name, name_prefix) else {
            continue;
        };
        let is_dir = entry
            .file_type()
            .is_ok_and(|ft| ft.is_dir() || (ft.is_symlink() && entry.path().is_dir()));
        if dirs_only && !is_dir {
            continue;
        }
        let suffix = if is_dir { "/" } else { "" };
        let label = format!("{name}{suffix}");
        let raw_insert = format!("{dir_part}{name}{suffix}");
        let insert_text = shell.escape_path(&raw_insert);
        if seen.insert(insert_text.clone()) {
            out.push(ScoredItem {
                rank,
                source_order: 3,
                item: CompletionItem {
                    label,
                    insert_text,
                    kind: if is_dir {
                        CompletionKind::Directory
                    } else {
                        CompletionKind::File
                    },
                    detail: None,
                },
            });
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
}

fn sort_and_finalize(
    mut scored: Vec<ScoredItem>,
    replace_from: usize,
    replace_to: usize,
) -> CompletionResult {
    scored.sort_unstable_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then_with(|| a.source_order.cmp(&b.source_order))
            .then_with(|| a.item.label.len().cmp(&b.item.label.len()))
            .then_with(|| a.item.label.cmp(&b.item.label))
    });

    // Drop scattered fuzzy noise when strong prefix/substring hits exist.
    if let Some(best) = scored.first().map(|s| s.rank)
        && best <= MatchRank::WordBoundary
    {
        scored.retain(|s| s.rank <= MatchRank::Substring);
    }

    let all_items: Vec<CompletionItem> = scored.into_iter().map(|s| s.item).collect();
    let longest_common_prefix = compute_longest_common_prefix(&all_items);
    let mut items = all_items;
    items.truncate(MAX_SUGGESTIONS);

    CompletionResult {
        items,
        replace_from,
        replace_to,
        longest_common_prefix,
    }
}

/// Computes the longest common prefix across candidate insertion texts (without trailing space).
pub fn compute_longest_common_prefix(items: &[CompletionItem]) -> Option<String> {
    if items.len() < 2 {
        return None;
    }
    let first = items.first()?.insert_text.trim_end_matches(' ');
    if first.is_empty() {
        return None;
    }
    let mut prefix_len = first.len();
    for item in items.iter().skip(1) {
        let other = item.insert_text.trim_end_matches(' ');
        let mut matched = 0usize;
        for (a, b) in first[..prefix_len].chars().zip(other.chars()) {
            if a != b {
                break;
            }
            matched += a.len_utf8();
        }
        prefix_len = matched;
        if prefix_len == 0 {
            return None;
        }
    }
    (prefix_len > 0).then(|| first[..prefix_len].to_owned())
}

/// Scores how well `candidate` matches `query` with a zero-allocation ASCII fast path.
pub fn match_rank(candidate: &str, query: &str) -> Option<MatchRank> {
    if query.is_empty() {
        return Some(MatchRank::Prefix);
    }
    if candidate.is_ascii() && query.is_ascii() {
        return match_rank_ascii(candidate.as_bytes(), query.as_bytes());
    }
    match_rank_unicode(candidate, query)
}

fn match_rank_ascii(cand: &[u8], query: &[u8]) -> Option<MatchRank> {
    if query.len() > cand.len() {
        return None;
    }
    if cand.len() == query.len() && cand.eq_ignore_ascii_case(query) {
        return Some(MatchRank::Exact);
    }
    if cand[..query.len()].eq_ignore_ascii_case(query) {
        return Some(MatchRank::Prefix);
    }

    // Word-boundary prefix after `-`, `_`, `/`, `.`, `:`, ` `.
    for i in 1..=(cand.len() - query.len()) {
        let prev = cand[i - 1];
        if matches!(prev, b'-' | b'_' | b'/' | b'.' | b':' | b' ')
            && cand[i..i + query.len()].eq_ignore_ascii_case(query)
        {
            return Some(MatchRank::WordBoundary);
        }
    }

    // Contiguous substring.
    for i in 1..=(cand.len() - query.len()) {
        if cand[i..i + query.len()].eq_ignore_ascii_case(query) {
            return Some(MatchRank::Substring);
        }
    }

    // Fuzzy subsequence with gap penalty.
    let mut q_idx = 0usize;
    let mut prev_pos: Option<usize> = None;
    let mut total_gap = 0usize;
    for (c_idx, &cb) in cand.iter().enumerate() {
        if cb.eq_ignore_ascii_case(&query[q_idx]) {
            if let Some(prev) = prev_pos {
                total_gap += c_idx - prev - 1;
            }
            prev_pos = Some(c_idx);
            q_idx += 1;
            if q_idx == query.len() {
                if total_gap > 16 {
                    return None;
                }
                let gap = u16::try_from(total_gap).unwrap_or(u16::MAX);
                return Some(MatchRank::Fuzzy(gap));
            }
        }
    }
    None
}

fn match_rank_unicode(candidate: &str, query: &str) -> Option<MatchRank> {
    let cand_lower: String = candidate.chars().flat_map(char::to_lowercase).collect();
    let query_lower: String = query.chars().flat_map(char::to_lowercase).collect();
    if cand_lower == query_lower {
        return Some(MatchRank::Exact);
    }
    if cand_lower.starts_with(&query_lower) {
        return Some(MatchRank::Prefix);
    }
    if let Some(pos) = cand_lower.find(&query_lower) {
        if pos > 0
            && cand_lower[..pos]
                .chars()
                .next_back()
                .is_some_and(|ch| matches!(ch, '-' | '_' | '/' | '.' | ':' | ' '))
        {
            return Some(MatchRank::WordBoundary);
        }
        return Some(MatchRank::Substring);
    }

    let mut q_chars = query_lower.chars().peekable();
    let mut prev_pos: Option<usize> = None;
    let mut total_gap = 0usize;
    for (c_idx, ch) in cand_lower.chars().enumerate() {
        if q_chars.peek() == Some(&ch) {
            if let Some(prev) = prev_pos {
                total_gap += c_idx - prev - 1;
            }
            prev_pos = Some(c_idx);
            q_chars.next();
            if q_chars.peek().is_none() {
                if total_gap > 16 {
                    return None;
                }
                let gap = u16::try_from(total_gap).unwrap_or(u16::MAX);
                return Some(MatchRank::Fuzzy(gap));
            }
        }
    }
    None
}

fn clamp_to_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}
