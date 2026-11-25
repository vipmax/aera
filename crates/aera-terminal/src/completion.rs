//! Fast local command, path, and history completion engine for the terminal input bar.

use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompletionKind {
    Command,
    Subcommand,
    Directory,
    File,
    History,
}

impl CompletionKind {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Command => "cmd",
            Self::Subcommand => "sub",
            Self::Directory => "dir",
            Self::File => "file",
            Self::History => "hist",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionItem {
    pub label: String,
    pub insert_text: String,
    pub kind: CompletionKind,
    pub detail: Option<String>,
}

const COMMON_COMMANDS: &[(&str, &str)] = &[
    ("git", "Distributed version control"),
    ("cargo", "Rust package manager"),
    ("rustc", "Rust compiler"),
    ("swift", "Swift compiler and package manager"),
    ("just", "Command runner"),
    ("npm", "Node package manager"),
    ("pnpm", "Fast package manager"),
    ("yarn", "JavaScript package manager"),
    ("bun", "All-in-one JavaScript runtime"),
    ("python3", "Python interpreter"),
    ("docker", "Container CLI"),
    ("ls", "List directory contents"),
    ("cd", "Change working directory"),
    ("pwd", "Print working directory"),
    ("cat", "Concatenate and print files"),
    ("rg", "Ripgrep text search"),
    ("fd", "Fast file finder"),
    ("grep", "Pattern searcher"),
    ("find", "Walk a file hierarchy"),
    ("mkdir", "Make directories"),
    ("rm", "Remove files or directories"),
    ("cp", "Copy files"),
    ("mv", "Move files"),
    ("touch", "Create or update file timestamps"),
    ("curl", "Transfer data from or to a server"),
    ("open", "Open files or URLs"),
    ("brew", "macOS package manager"),
    ("clear", "Clear terminal blocks"),
];

const GIT_SUBCOMMANDS: &[(&str, &str)] = &[
    ("status", "Show working tree status"),
    ("diff", "Show changes between commits"),
    ("log", "Show commit logs"),
    ("add", "Add file contents to index"),
    ("commit", "Record changes to the repository"),
    ("checkout", "Switch branches or restore files"),
    ("switch", "Switch branches"),
    ("branch", "List, create, or delete branches"),
    ("pull", "Fetch and integrate with remote"),
    ("push", "Update remote refs"),
    ("stash", "Stash changes in working directory"),
    ("rebase", "Reapply commits on top of another base"),
    ("reset", "Reset current HEAD"),
];

const CARGO_SUBCOMMANDS: &[(&str, &str)] = &[
    ("check", "Analyze the current package"),
    ("build", "Compile the current package"),
    ("test", "Execute unit and integration tests"),
    ("run", "Run a binary or example"),
    ("clippy", "Catch common mistakes and lints"),
    ("fmt", "Format all bin and lib files"),
    ("clean", "Remove target artifacts"),
    ("update", "Update dependencies in Cargo.lock"),
];

pub const MAX_SUGGESTIONS: usize = 5;

/// Computes up to [`MAX_SUGGESTIONS`] completions for `input` in `cwd`.
pub fn complete(input: &str, cwd: &Path, history: &[String]) -> (Vec<CompletionItem>, usize) {
    if input.trim().is_empty() {
        return (Vec::new(), 0);
    }

    let token_start = input
        .char_indices()
        .rfind(|(_, ch)| ch.is_whitespace())
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    let token = &input[token_start..];
    let prefix = &input[..token_start];
    let is_first_token = prefix.trim().is_empty();

    let mut items: Vec<CompletionItem> = Vec::new();

    if is_first_token {
        for cmd in history.iter().rev() {
            if cmd.starts_with(input)
                && cmd != input
                && !items.iter().any(|i| i.insert_text == *cmd)
            {
                items.push(CompletionItem {
                    label: cmd.clone(),
                    insert_text: cmd.clone(),
                    kind: CompletionKind::History,
                    detail: Some("history".to_owned()),
                });
            }
            if items.len() >= 2 {
                break;
            }
        }
        for &(cmd, desc) in COMMON_COMMANDS {
            if cmd.starts_with(token) && !items.iter().any(|i| i.insert_text == cmd) {
                items.push(CompletionItem {
                    label: cmd.to_owned(),
                    insert_text: cmd.to_owned(),
                    kind: CompletionKind::Command,
                    detail: Some(desc.to_owned()),
                });
            }
        }
    } else {
        let first_word = prefix.split_whitespace().next().unwrap_or("");
        let arg_count = prefix.split_whitespace().count();
        if arg_count == 1 && first_word == "git" {
            for &(sub, desc) in GIT_SUBCOMMANDS {
                if sub.starts_with(token) {
                    items.push(CompletionItem {
                        label: sub.to_owned(),
                        insert_text: sub.to_owned(),
                        kind: CompletionKind::Subcommand,
                        detail: Some(desc.to_owned()),
                    });
                }
            }
        } else if arg_count == 1 && first_word == "cargo" {
            for &(sub, desc) in CARGO_SUBCOMMANDS {
                if sub.starts_with(token) {
                    items.push(CompletionItem {
                        label: sub.to_owned(),
                        insert_text: sub.to_owned(),
                        kind: CompletionKind::Subcommand,
                        detail: Some(desc.to_owned()),
                    });
                }
            }
        }

        // Filesystem entries in cwd (or relative subpath)
        let dirs_only = first_word == "cd";
        collect_path_completions(token, cwd, dirs_only, &mut items);
    }

    items.truncate(MAX_SUGGESTIONS);
    (items, token_start)
}

fn collect_path_completions(
    token: &str,
    cwd: &Path,
    dirs_only: bool,
    out: &mut Vec<CompletionItem>,
) {
    let (dir_part, name_prefix) = match token.rfind('/') {
        Some(idx) => (&token[..=idx], &token[idx + 1..]),
        None => ("", token),
    };

    let search_dir = if dir_part.is_empty() {
        cwd.to_path_buf()
    } else if let Some(rest) = dir_part.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            Path::new(&home).join(rest)
        } else {
            return;
        }
    } else {
        cwd.join(dir_part)
    };

    let Ok(entries) = std::fs::read_dir(&search_dir) else {
        return;
    };

    let mut collected: Vec<CompletionItem> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let file_name = entry.file_name();
            let name = file_name.to_str()?;
            if name.starts_with('.') && !name_prefix.starts_with('.') {
                return None;
            }
            if !name.starts_with(name_prefix) {
                return None;
            }
            let is_dir = entry.file_type().ok().is_some_and(|ft| ft.is_dir());
            if dirs_only && !is_dir {
                return None;
            }
            let suffix = if is_dir { "/" } else { "" };
            Some(CompletionItem {
                label: format!("{name}{suffix}"),
                insert_text: format!("{dir_part}{name}{suffix}"),
                kind: if is_dir {
                    CompletionKind::Directory
                } else {
                    CompletionKind::File
                },
                detail: None,
            })
        })
        .collect();

    collected.sort_by(|a, b| a.label.cmp(&b.label));
    out.extend(collected);
}
