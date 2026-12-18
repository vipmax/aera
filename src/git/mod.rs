//! Git status and unified diff loading into [`aera_multibuffer::MultiBuffer`].

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use aera_multibuffer::{
    Buffer, DiffHunk, DiffLineKind, DiffLineMeta, Excerpt, FileDiffStatus, FileDiskState,
    MultiBuffer,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GitChangeStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
}

impl GitChangeStatus {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Modified => "M",
            Self::Added => "A",
            Self::Deleted => "D",
            Self::Renamed => "R",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitChangedFile {
    pub path: Arc<str>,
    pub status: GitChangeStatus,
    pub additions: u32,
    pub deletions: u32,
}

const _: () = assert!(std::mem::size_of::<GitChangedFile>() == 32);

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ComparisonTarget {
    #[default]
    WorkingTree,
    Branch(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: PathBuf,
    pub canonical_path: Option<PathBuf>,
    pub branch: String,
    pub is_main: bool,
}

#[derive(Clone, Debug, Default)]
pub struct GitBranchMetadata {
    pub current_branch: String,
    pub local_branches: Vec<String>,
    pub worktrees: Vec<GitWorktree>,
}

#[derive(Clone, Debug)]
pub struct GitRepoSnapshot {
    pub files: Vec<GitChangedFile>,
    pub multi_buffer: MultiBuffer,
}

#[derive(Clone, Debug)]
pub struct SingleFileDiff {
    pub file: Option<GitChangedFile>,
    pub buffers: Vec<Buffer>,
    pub excerpts: Vec<Excerpt>,
}

/// Creates a `git` subprocess configured to avoid flashing a console window on Windows.
pub(crate) fn git_command() -> Command {
    let mut cmd = Command::new("git");
    aera_ui::hide_console_window(&mut cmd);
    cmd
}

/// Resolves the git repository root for `dir`, if any.
pub fn find_repo_root(dir: &Path) -> Option<PathBuf> {
    let output = git_command()
        .args(["rev-parse", "--show-toplevel"])
        .current_dir(dir)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if raw.is_empty() {
        None
    } else {
        let path = PathBuf::from(raw);
        Some(aera_ui::canonicalize_path(&path).unwrap_or(path))
    }
}

mod diff;
#[cfg(test)]
mod tests;
mod turn_diff;
mod worktree;

pub use diff::{
    load_commit_diff_snapshot, load_file_diff, load_repo_snapshot, load_repo_snapshot_for_target,
    parse_diff_bytes,
};
pub use turn_diff::GitTurnDiffBackend;
pub use worktree::{create_worktree, load_branch_metadata, remove_worktree};
