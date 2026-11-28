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
    pub path: String,
    pub status: GitChangeStatus,
    pub additions: usize,
    pub deletions: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum ComparisonTarget {
    #[default]
    WorkingTree,
    Branch(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: PathBuf,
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

/// Resolves the git repository root for `dir`, if any.
pub fn find_repo_root(dir: &Path) -> Option<PathBuf> {
    let output = Command::new("git")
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
        Some(PathBuf::from(raw))
    }
}

/// Loads full `git diff` + untracked files for `repo_root` into a [`MultiBuffer`] and file list.
pub fn load_repo_snapshot(repo_root: &Path) -> GitRepoSnapshot {
    load_repo_snapshot_for_target(repo_root, &ComparisonTarget::WorkingTree)
}

/// Loads diff against `target` (`WorkingTree` or a branch) + untracked files for `repo_root`.
pub fn load_repo_snapshot_for_target(
    repo_root: &Path,
    target: &ComparisonTarget,
) -> GitRepoSnapshot {
    let raw_bytes = match target {
        ComparisonTarget::WorkingTree => read_repo_diff_bytes(repo_root),
        ComparisonTarget::Branch(branch) => read_branch_diff_bytes(repo_root, branch),
    };
    let ignored = query_check_ignore(repo_root, &raw_bytes);
    let (mut multi_buffer, files) = parse_diff_bytes(&raw_bytes, &ignored, false);
    if matches!(target, ComparisonTarget::WorkingTree) {
        attach_working_tree_disk_metadata(repo_root, &mut multi_buffer);
    }
    GitRepoSnapshot {
        files,
        multi_buffer,
    }
}

/// Loads the unified patch diff of a single commit (`hash`) into a [`GitRepoSnapshot`].
pub fn load_commit_diff_snapshot(repo_root: &Path, hash: &str) -> GitRepoSnapshot {
    let raw_bytes = Command::new("git")
        .args(["show", "--format=", "--patch", "-m", "--first-parent", hash])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map_or_default(|out| out.stdout);
    let (multi_buffer, files) = parse_diff_bytes(&raw_bytes, &HashSet::new(), false);
    GitRepoSnapshot {
        files,
        multi_buffer,
    }
}

/// Loads current branch, local branches, and worktrees for `repo_root`.
pub fn load_branch_metadata(repo_root: &Path) -> GitBranchMetadata {
    let current_branch = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty() && s != "HEAD")
        .unwrap_or_else(|| {
            Command::new("git")
                .args(["rev-parse", "--short", "HEAD"])
                .current_dir(repo_root)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "HEAD".to_string())
        });

    let local_branches = Command::new("git")
        .args([
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)",
            "refs/heads",
        ])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map_or_else(Vec::new, |o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(ToOwned::to_owned)
                .collect::<Vec<_>>()
        });

    let worktrees = Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map_or_else(Vec::new, |o| {
            parse_worktrees_porcelain(&String::from_utf8_lossy(&o.stdout))
        });

    GitBranchMetadata {
        current_branch,
        local_branches,
        worktrees,
    }
}

fn parse_worktrees_porcelain(raw: &str) -> Vec<GitWorktree> {
    let mut out = Vec::new();
    let mut cur_path: Option<PathBuf> = None;
    let mut cur_branch: Option<String> = None;
    let mut is_bare = false;

    let flush = |out: &mut Vec<GitWorktree>,
                 cur_path: &mut Option<PathBuf>,
                 cur_branch: &mut Option<String>,
                 is_bare: &mut bool| {
        if let Some(path) = cur_path.take()
            && !*is_bare
        {
            let is_main = out.is_empty();
            let branch = cur_branch.take().unwrap_or_else(|| "HEAD".to_string());
            out.push(GitWorktree {
                path,
                branch,
                is_main,
            });
        } else {
            cur_branch.take();
        }
        *is_bare = false;
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(&mut out, &mut cur_path, &mut cur_branch, &mut is_bare);
            continue;
        }
        if let Some(p) = trimmed.strip_prefix("worktree ") {
            cur_path = Some(PathBuf::from(p));
        } else if let Some(b) = trimmed.strip_prefix("branch ") {
            let short = b.strip_prefix("refs/heads/").unwrap_or(b);
            cur_branch = Some(short.to_string());
        } else if trimmed == "detached" && cur_branch.is_none() {
            cur_branch = Some("detached".to_string());
        } else if trimmed == "bare" {
            is_bare = true;
        }
    }
    flush(&mut out, &mut cur_path, &mut cur_branch, &mut is_bare);
    out
}

/// Creates a new git worktree for `branch` under `~/aera/worktrees/<repo>/<branch>`.
pub fn create_worktree(
    repo_root: &Path,
    branch: &str,
    base_ref: Option<&str>,
) -> Result<PathBuf, String> {
    let branch = branch.trim();
    if branch.is_empty() {
        return Err("Branch name is required".to_string());
    }
    let home = std::env::var_os("HOME").ok_or_else(|| "HOME not set".to_string())?;
    let repo_name = repo_root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "repo".to_string());
    let sanitized_branch: String = branch
        .chars()
        .map(|c| {
            if c == '/' || c == '\\' || c == ' ' {
                '-'
            } else {
                c
            }
        })
        .collect();
    let target_dir = PathBuf::from(home)
        .join("aera")
        .join("worktrees")
        .join(repo_name)
        .join(sanitized_branch);

    if let Some(parent) = target_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let branch_exists = Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(repo_root)
        .status()
        .is_ok_and(|s| s.success());

    let mut cmd = Command::new("git");
    cmd.current_dir(repo_root);
    let target_str = target_dir.to_string_lossy().to_string();
    if branch_exists {
        cmd.args(["worktree", "add", &target_str, branch]);
    } else {
        cmd.args(["worktree", "add", "-b", branch, &target_str]);
        if let Some(base) = base_ref.map(str::trim).filter(|s| !s.is_empty()) {
            cmd.arg(base);
        }
    }

    let out = cmd.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(target_dir)
    } else {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if msg.is_empty() {
            "Failed to create worktree".to_string()
        } else {
            msg
        })
    }
}

/// Removes a linked git worktree at `worktree_path`.
pub fn remove_worktree(repo_root: &Path, worktree_path: &Path, force: bool) -> Result<(), String> {
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    let path_str = worktree_path.to_string_lossy().to_string();
    args.push(&path_str);

    let out = Command::new("git")
        .args(args)
        .current_dir(repo_root)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if msg.is_empty() {
            "Failed to remove worktree".to_string()
        } else {
            msg
        })
    }
}

/// Computes diff for a single relative path inside `repo_root` for incremental watcher updates.
pub fn load_file_diff(repo_root: &Path, rel_path: &str, collapsed: bool) -> SingleFileDiff {
    if is_ignored_path(repo_root, rel_path) {
        return SingleFileDiff {
            file: None,
            buffers: Vec::new(),
            excerpts: Vec::new(),
        };
    }

    let mut raw_bytes = Command::new("git")
        .args(["diff", "HEAD", "--", rel_path])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map_or_default(|out| out.stdout);

    if raw_bytes.is_empty() {
        let is_untracked = Command::new("git")
            .args(["ls-files", "--others", "--exclude-standard", "--", rel_path])
            .current_dir(repo_root)
            .output()
            .is_ok_and(|out| {
                out.status.success() && !String::from_utf8_lossy(&out.stdout).trim().is_empty()
            });

        if is_untracked
            && let Ok(out) = Command::new("git")
                .args(["diff", "--no-index", "--", "/dev/null", rel_path])
                .current_dir(repo_root)
                .output()
        {
            raw_bytes = out.stdout;
        }
    }

    if raw_bytes.is_empty() {
        return SingleFileDiff {
            file: None,
            buffers: Vec::new(),
            excerpts: Vec::new(),
        };
    }

    let (mut mb, mut files) = parse_diff_bytes(&raw_bytes, &HashSet::new(), collapsed);
    attach_working_tree_disk_metadata(repo_root, &mut mb);
    let buffers = mb.take_all_buffers();
    let excerpts = mb.excerpts.take_vec();
    let file = files.drain(..).next();

    SingleFileDiff {
        file,
        buffers,
        excerpts,
    }
}

fn read_branch_diff_bytes(repo_path: &Path, branch: &str) -> Vec<u8> {
    let mut raw_bytes = Command::new("git")
        .args(["diff", branch])
        .current_dir(repo_path)
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map_or_default(|out| out.stdout);
    append_untracked_diff_bytes(repo_path, &mut raw_bytes);
    raw_bytes
}

fn read_repo_diff_bytes(repo_path: &Path) -> Vec<u8> {
    let output = Command::new("git")
        .args(["diff", "HEAD"])
        .current_dir(repo_path)
        .output();

    let mut raw_bytes = match output {
        Ok(out) if out.status.success() && !out.stdout.is_empty() => out.stdout,
        _ => Command::new("git")
            .args(["diff"])
            .current_dir(repo_path)
            .output()
            .map_or_default(|out| out.stdout),
    };

    append_untracked_diff_bytes(repo_path, &mut raw_bytes);
    raw_bytes
}

fn append_untracked_diff_bytes(repo_path: &Path, raw_bytes: &mut Vec<u8>) {
    if let Ok(untracked_out) = Command::new("git")
        .args(["ls-files", "--others", "--exclude-standard"])
        .current_dir(repo_path)
        .output()
        && untracked_out.status.success()
        && !untracked_out.stdout.is_empty()
    {
        let untracked_str = String::from_utf8_lossy(&untracked_out.stdout);
        for file_path in untracked_str.lines() {
            let file_path = file_path.trim();
            if file_path.is_empty() {
                continue;
            }
            if let Ok(diff_out) = Command::new("git")
                .args(["diff", "--no-index", "--", "/dev/null", file_path])
                .current_dir(repo_path)
                .output()
                && !diff_out.stdout.is_empty()
            {
                if !raw_bytes.is_empty() && !raw_bytes.ends_with(b"\n") {
                    raw_bytes.push(b'\n');
                }
                raw_bytes.extend_from_slice(&diff_out.stdout);
            }
        }
    }
}

fn is_ignored_path(repo_path: &Path, rel_path: &str) -> bool {
    Command::new("git")
        .args(["check-ignore", "-q", "--no-index", "--", rel_path])
        .current_dir(repo_path)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn parse_diff_git_header(rest: &str) -> (&str, &str) {
    if let Some(after_a) = rest.strip_prefix("a/") {
        for (idx, _) in after_a.match_indices(" b/") {
            let old_p = &after_a[..idx];
            let new_p = &after_a[idx + 3..];
            if old_p == new_p {
                return (old_p, new_p);
            }
        }
        if let Some((old_p, new_p)) = after_a.rsplit_once(" b/") {
            return (old_p, new_p);
        }
    }
    if let Some((old_raw, new_raw)) = rest.rsplit_once(" b/") {
        return (old_raw.trim_start_matches("a/"), new_raw);
    }
    let mut parts = rest.split_whitespace();
    let old_p = parts.next().unwrap_or("").trim_start_matches("a/");
    let new_p = parts.next().unwrap_or("").trim_start_matches("b/");
    (old_p, new_p)
}

fn query_check_ignore(repo_path: &Path, raw_bytes: &[u8]) -> HashSet<String> {
    let mut paths = Vec::new();
    for line in raw_bytes.split(|&b| b == b'\n') {
        if let Some(rest) = line.strip_prefix(b"diff --git ") {
            let line_str = std::str::from_utf8(rest).unwrap_or("");
            let (old_p, new_p) = parse_diff_git_header(line_str);
            if !old_p.is_empty() && old_p != "/dev/null" {
                paths.push(old_p);
            }
            if !new_p.is_empty() && new_p != "/dev/null" {
                paths.push(new_p);
            }
        }
    }

    if paths.is_empty() {
        return HashSet::new();
    }

    let Ok(mut child) = Command::new("git")
        .args(["check-ignore", "--no-index", "--stdin"])
        .current_dir(repo_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return HashSet::new();
    };

    if let Some(mut stdin) = child.stdin.take() {
        for p in &paths {
            let _ = writeln!(stdin, "{p}");
        }
    }

    let Ok(output) = child.wait_with_output() else {
        return HashSet::new();
    };

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

struct CurrentFile {
    display_path: String,
    path_arc: Arc<str>,
    status: FileDiffStatus,
    change_status: GitChangeStatus,
    additions: usize,
    deletions: usize,
    in_hunk: bool,
    total_lines: usize,
    hunks: Vec<DiffHunk>,
    cur_hunk_text: String,
    cur_hunk_metas: Vec<DiffLineMeta>,
    cur_old_range: std::ops::Range<usize>,
    cur_new_range: std::ops::Range<usize>,
}

impl CurrentFile {
    fn new(display_path: String) -> Self {
        let path_arc: Arc<str> = Arc::from(display_path.as_str());
        Self {
            display_path,
            path_arc,
            status: FileDiffStatus::Modified,
            change_status: GitChangeStatus::Modified,
            additions: 0,
            deletions: 0,
            in_hunk: false,
            total_lines: 0,
            hunks: Vec::new(),
            cur_hunk_text: String::new(),
            cur_hunk_metas: Vec::new(),
            cur_old_range: 0..0,
            cur_new_range: 0..0,
        }
    }

    fn push_hunk_line(
        &mut self,
        kind: DiffLineKind,
        text: &str,
        old_lineno: Option<usize>,
        new_lineno: Option<usize>,
    ) {
        let start = self.cur_hunk_text.len();
        self.cur_hunk_text.push_str(text);
        let end = self.cur_hunk_text.len();
        self.cur_hunk_metas.push(DiffLineMeta::new(
            kind,
            start..end,
            old_lineno,
            new_lineno,
            None,
        ));
        self.total_lines += 1;
    }

    fn flush_hunk(&mut self) {
        if !self.cur_hunk_metas.is_empty() {
            let text = std::mem::take(&mut self.cur_hunk_text);
            let mut metas = std::mem::take(&mut self.cur_hunk_metas);
            aera_multibuffer::process_word_diffs_flat(&text, &mut metas);
            self.hunks.push(DiffHunk::from_flat(
                self.cur_old_range.clone(),
                self.cur_new_range.clone(),
                Arc::from(text),
                metas,
            ));
        }
    }

    fn flush_into(
        mut self,
        mb: &mut MultiBuffer,
        changed_files: &mut Vec<GitChangedFile>,
        default_collapsed: bool,
    ) {
        self.flush_hunk();
        changed_files.push(GitChangedFile {
            path: self.display_path,
            status: self.change_status,
            additions: self.additions,
            deletions: self.deletions,
        });

        let buffer = Buffer::new_lazy_diff(
            Arc::clone(&self.path_arc),
            1,
            self.total_lines,
            self.additions,
            self.deletions,
        );
        let buf_id = mb.add_buffer(buffer);

        let mut line_offset = 0usize;
        for (idx, hunk) in self.hunks.into_iter().enumerate() {
            let hunk_line_count = hunk.line_count();
            let mut excerpt = Excerpt::new(
                buf_id,
                Arc::clone(&self.path_arc),
                self.status,
                line_offset..(line_offset + hunk_line_count),
                Some(Arc::new(hunk)),
                idx == 0,
            );
            line_offset += hunk_line_count;
            excerpt.is_collapsed = default_collapsed;
            mb.add_excerpt(excerpt);
        }
    }
}

pub fn parse_diff_bytes(
    raw_bytes: &[u8],
    ignored: &HashSet<String>,
    default_collapsed: bool,
) -> (MultiBuffer, Vec<GitChangedFile>) {
    let mut mb = MultiBuffer::new();
    let mut changed_files = Vec::new();
    let mut current_file: Option<CurrentFile> = None;
    let mut old_line_num: usize = 0;
    let mut new_line_num: usize = 0;

    for raw_line in raw_bytes.split(|&b| b == b'\n') {
        let line_str = std::str::from_utf8(raw_line).unwrap_or("");
        let line = line_str.trim_end_matches('\r');

        if let Some(rest) = line.strip_prefix("diff --git ") {
            if let Some(prev) = current_file.take() {
                prev.flush_into(&mut mb, &mut changed_files, default_collapsed);
            }

            let (old_p, new_p) = parse_diff_git_header(rest);
            let display = if !new_p.is_empty() && new_p != "/dev/null" {
                new_p
            } else {
                old_p
            };

            if ignored.contains(display) || ignored.contains(old_p) || ignored.contains(new_p) {
                continue;
            }

            current_file = Some(CurrentFile::new(display.to_string()));
            continue;
        }

        let Some(f) = current_file.as_mut() else {
            continue;
        };

        if line.starts_with("@@ ") {
            f.flush_hunk();
            f.in_hunk = true;
            if let Some((old_start, new_start)) = parse_hunk_header(line) {
                old_line_num = old_start as usize;
                new_line_num = new_start as usize;
                f.cur_old_range = old_line_num..old_line_num;
                f.cur_new_range = new_line_num..new_line_num;
            }
        } else if !f.in_hunk {
            if line.starts_with("new file mode") {
                f.status = FileDiffStatus::Added;
                f.change_status = GitChangeStatus::Added;
            } else if line.starts_with("deleted file mode") {
                f.status = FileDiffStatus::Deleted;
                f.change_status = GitChangeStatus::Deleted;
            } else if line.starts_with("rename from ") {
                f.status = FileDiffStatus::Renamed;
                f.change_status = GitChangeStatus::Renamed;
            }
        } else if let Some(added) = line.strip_prefix('+') {
            f.additions += 1;
            f.push_hunk_line(DiffLineKind::Added, added, None, Some(new_line_num));
            new_line_num += 1;
            f.cur_new_range.end = new_line_num;
        } else if let Some(deleted) = line.strip_prefix('-') {
            f.deletions += 1;
            f.push_hunk_line(DiffLineKind::Deleted, deleted, Some(old_line_num), None);
            old_line_num += 1;
            f.cur_old_range.end = old_line_num;
        } else if let Some(ctx) = line.strip_prefix(' ') {
            f.push_hunk_line(
                DiffLineKind::Unchanged,
                ctx,
                Some(old_line_num),
                Some(new_line_num),
            );
            old_line_num += 1;
            new_line_num += 1;
            f.cur_old_range.end = old_line_num;
            f.cur_new_range.end = new_line_num;
        }
    }

    if let Some(prev) = current_file.take() {
        prev.flush_into(&mut mb, &mut changed_files, default_collapsed);
    }
    (mb, changed_files)
}

fn attach_working_tree_disk_metadata(repo_root: &Path, mb: &mut MultiBuffer) {
    mb.base_directory = Some(repo_root.to_path_buf());
    for arc_buf in mb.buffers.values_mut() {
        let full_path = repo_root.join(&*arc_buf.file_path);
        let disk_state = FileDiskState::query(&full_path);
        let buf = std::sync::Arc::make_mut(arc_buf);
        buf.full_disk_path = Some(full_path);
        buf.saved_disk_state = disk_state;
    }
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let mut parts = line.split("@@");
    parts.next()?;
    let range_part = parts.next()?.trim();
    let mut ranges = range_part.split_whitespace();

    let old_range = ranges.next()?;
    let new_range = ranges.next()?;

    let old_start = old_range
        .trim_start_matches('-')
        .split(',')
        .next()?
        .parse::<u32>()
        .ok()?;

    let new_start = new_range
        .trim_start_matches('+')
        .split(',')
        .next()?
        .parse::<u32>()
        .ok()?;

    Some((old_start, new_start))
}

/// Git-backed implementation of [`aera_agent_chat::TurnDiffBackend`].
#[derive(Debug, Clone, Copy, Default)]
pub struct GitTurnDiffBackend;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PreTurnGitSnapshot {
    #[serde(default)]
    base_commit_hash: Option<String>,
    #[serde(default)]
    base_index_hash: Option<String>,
    #[serde(default)]
    untracked_files: std::collections::BTreeSet<String>,
    #[serde(default)]
    untracked_mod_times_ms: std::collections::BTreeMap<String, u128>,
    #[serde(default)]
    untracked_blob_hashes: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    is_git_repository: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum SavedFileContent {
    Text(String),
    Base64(String),
}

impl SavedFileContent {
    fn from_bytes(bytes: &[u8]) -> Self {
        match std::str::from_utf8(bytes) {
            Ok(text) => Self::Text(text.to_string()),
            Err(_) => Self::Base64(aera_agent_chat::encode_base64(bytes)),
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Text(text) => text.as_bytes().to_vec(),
            Self::Base64(b64) => aera_agent_chat::decode_base64(b64).unwrap_or_default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize, Default)]
struct GitTurnState {
    #[serde(default)]
    base_commit_hash: Option<String>,
    #[serde(default)]
    base_index_hash: Option<String>,
    #[serde(default)]
    post_turn_commit_hash: Option<String>,
    #[serde(default)]
    post_index_hash: Option<String>,
    #[serde(default)]
    saved_created_files: std::collections::BTreeMap<String, SavedFileContent>,
    #[serde(default)]
    pre_turn_untracked_blobs: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    created_files: Vec<String>,
    #[serde(default)]
    modified_files: Vec<String>,
    #[serde(default)]
    deleted_files: Vec<String>,
}

impl GitTurnState {
    fn from_summary(summary: &aera_agent_chat::EditedFilesSummary) -> Self {
        summary
            .backend_state
            .as_ref()
            .and_then(|v| serde_json::from_value::<Self>(v.clone()).ok())
            .unwrap_or_default()
    }

    fn save_into(&self, summary: &mut aera_agent_chat::EditedFilesSummary) {
        summary.backend_state = serde_json::to_value(self).ok();
    }

    fn has_revert_data(&self) -> bool {
        self.base_commit_hash.is_some()
            || !self.created_files.is_empty()
            || !self.modified_files.is_empty()
            || !self.deleted_files.is_empty()
            || !self.pre_turn_untracked_blobs.is_empty()
    }
}

fn file_mtime_ms(path: &Path) -> Option<u128> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    let dur = modified.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(dur.as_millis())
}

fn run_git_bytes(working_dir: &Path, args: &[&str], allow_statuses: &[i32]) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(working_dir)
        .args(["-c", "user.name=Aera", "-c", "user.email=aera@local"])
        .args(args)
        .output()
        .ok()?;
    let code = output.status.code().unwrap_or(-1);
    if allow_statuses.contains(&code) {
        Some(output.stdout)
    } else {
        None
    }
}

fn run_git_string(working_dir: &Path, args: &[&str]) -> Option<String> {
    let bytes = run_git_bytes(working_dir, args, &[0])?;
    Some(String::from_utf8_lossy(&bytes).trim().to_string())
}

fn resolve_git_root(working_dir: &Path) -> Option<PathBuf> {
    if !working_dir.exists() {
        return None;
    }
    let top = run_git_string(working_dir, &["rev-parse", "--show-toplevel"])?;
    if top.is_empty() {
        return None;
    }
    let root = PathBuf::from(top);
    Some(root.canonicalize().unwrap_or(root))
}

fn parse_porcelain_v2_status(status_bytes: &[u8]) -> (Option<String>, bool, Vec<String>) {
    let mut head_oid: Option<String> = None;
    let mut has_tracked_dirty = false;
    let mut untracked_list = Vec::new();

    let records: Vec<&[u8]> = status_bytes
        .split(|&b| b == 0)
        .filter(|r| !r.is_empty())
        .collect();
    let mut idx = 0usize;
    while idx < records.len() {
        let record = String::from_utf8_lossy(records[idx]);
        idx += 1;
        if let Some(oid) = record.strip_prefix("# branch.oid ") {
            if !oid.is_empty() && oid != "(initial)" {
                head_oid = Some(oid.to_string());
            }
        } else if record.starts_with("2 ") {
            has_tracked_dirty = true;
            if idx < records.len() {
                idx += 1;
            }
        } else if record.starts_with("1 ") || record.starts_with("u ") {
            has_tracked_dirty = true;
        } else if let Some(path) = record.strip_prefix("? ")
            && !path.is_empty()
        {
            untracked_list.push(path.to_string());
        }
    }
    (head_oid, has_tracked_dirty, untracked_list)
}

fn list_untracked_files(working_dir: &Path) -> Option<Vec<String>> {
    let bytes = run_git_bytes(
        working_dir,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
        &[0],
    )?;
    Some(parse_porcelain_v2_status(&bytes).2)
}

fn capture_pre_turn_snapshot(working_dir: &Path) -> Option<PreTurnGitSnapshot> {
    let repo_root = resolve_git_root(working_dir)?;
    let working_dir = repo_root.as_path();
    let status_bytes = run_git_bytes(
        working_dir,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
        &[0],
    )?;

    let (head_oid, has_tracked_dirty, untracked_list) = parse_porcelain_v2_status(&status_bytes);
    let mut untracked_files = std::collections::BTreeSet::new();
    let mut mod_times = std::collections::BTreeMap::new();
    for path in &untracked_list {
        untracked_files.insert(path.clone());
        let full = working_dir.join(path);
        if let Some(ms) = file_mtime_ms(&full) {
            mod_times.insert(path.clone(), ms);
        }
    }

    let (base_commit_hash, base_index_hash) = if has_tracked_dirty {
        match run_git_string(working_dir, &["stash", "create"]) {
            Some(stash) if !stash.is_empty() => {
                let idx_hash = run_git_string(
                    working_dir,
                    &["rev-parse", "--verify", &format!("{stash}^2")],
                )
                .or_else(|| head_oid.clone());
                (Some(stash), idx_hash)
            }
            Some(_) => (
                head_oid.clone().or_else(|| Some("HEAD".to_string())),
                head_oid,
            ),
            None => (None, head_oid),
        }
    } else {
        (
            Some(head_oid.clone().unwrap_or_else(|| "HEAD".to_string())),
            head_oid,
        )
    };

    let mut blob_hashes = std::collections::BTreeMap::new();
    if !untracked_list.is_empty() {
        for chunk in untracked_list.chunks(200) {
            let mut args = vec!["hash-object", "-w", "--"];
            for p in chunk {
                args.push(p.as_str());
            }
            if let Some(out) = run_git_string(working_dir, &args) {
                let shas: Vec<&str> = out
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .collect();
                if shas.len() == chunk.len() {
                    for (path, sha) in chunk.iter().zip(shas) {
                        blob_hashes.insert(path.clone(), sha.to_string());
                    }
                }
            }
        }
    }

    Some(PreTurnGitSnapshot {
        base_commit_hash,
        base_index_hash,
        untracked_files,
        untracked_mod_times_ms: mod_times,
        untracked_blob_hashes: blob_hashes,
        is_git_repository: true,
    })
}

fn parse_raw_diff_z(bytes: &[u8]) -> Vec<(char, String)> {
    let tokens: Vec<&[u8]> = bytes.split(|&b| b == 0).filter(|t| !t.is_empty()).collect();
    let mut entries = Vec::new();
    let mut i = 0usize;
    while i < tokens.len() {
        let meta = String::from_utf8_lossy(tokens[i]);
        i += 1;
        if !meta.starts_with(':') {
            continue;
        }
        let status_field = meta.split_whitespace().last().unwrap_or("");
        let status_char = status_field.chars().next().unwrap_or('M');
        if matches!(status_char, 'R' | 'C') {
            if i + 1 < tokens.len() {
                let old_path = String::from_utf8_lossy(tokens[i]).to_string();
                let new_path = String::from_utf8_lossy(tokens[i + 1]).to_string();
                i += 2;
                if status_char == 'R' && !old_path.is_empty() {
                    entries.push(('D', old_path));
                }
                if !new_path.is_empty() {
                    entries.push(('A', new_path));
                }
            } else {
                break;
            }
        } else if i < tokens.len() {
            let path = String::from_utf8_lossy(tokens[i]).to_string();
            i += 1;
            if !path.is_empty() {
                entries.push((status_char, path));
            }
        }
    }
    entries
}

fn parse_numstat_z(bytes: &[u8]) -> std::collections::BTreeMap<String, (usize, usize)> {
    let mut map = std::collections::BTreeMap::new();
    let tokens: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    let mut i = 0usize;
    while i < tokens.len() {
        let rec = String::from_utf8_lossy(tokens[i]);
        i += 1;
        if rec.is_empty() {
            continue;
        }
        let parts: Vec<&str> = rec.splitn(3, '\t').collect();
        if parts.len() < 3 {
            continue;
        }
        let adds = parts[0].trim().parse::<usize>().unwrap_or(0);
        let dels = parts[1].trim().parse::<usize>().unwrap_or(0);
        let path_part = parts[2];
        if path_part.is_empty() {
            if i + 1 < tokens.len() {
                let new_path = String::from_utf8_lossy(tokens[i + 1]).to_string();
                i += 2;
                if !new_path.is_empty() {
                    map.insert(new_path, (adds, dels));
                }
            }
        } else {
            map.insert(path_part.to_string(), (adds, dels));
        }
    }
    map
}

fn build_text_file_patch(
    file_path: &str,
    old_bytes: Option<&[u8]>,
    new_bytes: Option<&[u8]>,
) -> (usize, usize, String) {
    match (old_bytes, new_bytes) {
        (None, Some(new_b)) => {
            if new_b.contains(&0) || std::str::from_utf8(new_b).is_err() {
                let patch = format!(
                    "diff --git a/{file_path} b/{file_path}\nnew file mode 100644\nBinary files /dev/null and b/{file_path} differ\n"
                );
                return (0, 0, patch);
            }
            let text = String::from_utf8_lossy(new_b);
            if text.is_empty() {
                let patch = format!(
                    "diff --git a/{file_path} b/{file_path}\nnew file mode 100644\n--- /dev/null\n+++ b/{file_path}\n"
                );
                return (0, 0, patch);
            }
            let has_trailing_nl = text.ends_with('\n');
            let body = text.strip_suffix('\n').unwrap_or(&text);
            let lines: Vec<&str> = body.split('\n').collect();
            let mut patch = format!(
                "diff --git a/{file_path} b/{file_path}\nnew file mode 100644\n--- /dev/null\n+++ b/{file_path}\n@@ -0,0 +1,{} @@\n",
                lines.len()
            );
            for line in &lines {
                patch.push('+');
                patch.push_str(line);
                patch.push('\n');
            }
            if !has_trailing_nl {
                patch.push_str("\\ No newline at end of file\n");
            }
            (lines.len(), 0, patch)
        }
        (Some(old_b), None) => {
            if old_b.contains(&0) || std::str::from_utf8(old_b).is_err() {
                let patch = format!(
                    "diff --git a/{file_path} b/{file_path}\ndeleted file mode 100644\nBinary files a/{file_path} and /dev/null differ\n"
                );
                return (0, 0, patch);
            }
            let text = String::from_utf8_lossy(old_b);
            if text.is_empty() {
                let patch = format!(
                    "diff --git a/{file_path} b/{file_path}\ndeleted file mode 100644\n--- a/{file_path}\n+++ /dev/null\n"
                );
                return (0, 0, patch);
            }
            let has_trailing_nl = text.ends_with('\n');
            let body = text.strip_suffix('\n').unwrap_or(&text);
            let lines: Vec<&str> = body.split('\n').collect();
            let mut patch = format!(
                "diff --git a/{file_path} b/{file_path}\ndeleted file mode 100644\n--- a/{file_path}\n+++ /dev/null\n@@ -1,{} +0,0 @@\n",
                lines.len()
            );
            for line in &lines {
                patch.push('-');
                patch.push_str(line);
                patch.push('\n');
            }
            if !has_trailing_nl {
                patch.push_str("\\ No newline at end of file\n");
            }
            (0, lines.len(), patch)
        }
        (Some(old_b), Some(new_b)) => {
            let (Ok(old_str), Ok(new_str)) =
                (std::str::from_utf8(old_b), std::str::from_utf8(new_b))
            else {
                let patch = format!(
                    "diff --git a/{file_path} b/{file_path}\nBinary files a/{file_path} and b/{file_path} differ\n"
                );
                return (0, 0, patch);
            };
            if old_str == new_str {
                return (0, 0, String::new());
            }
            let (hunk, adds, dels) = aera_multibuffer::compute_diff_hunk(Some(old_str), new_str);
            if hunk.is_empty() {
                return (0, 0, String::new());
            }
            let mut patch = format!(
                "diff --git a/{file_path} b/{file_path}\n--- a/{file_path}\n+++ b/{file_path}\n@@ -{},{} +{},{} @@\n",
                hunk.old_range.start,
                hunk.old_range.len(),
                hunk.new_range.start,
                hunk.new_range.len(),
            );
            for line in hunk.lines() {
                match line.kind {
                    DiffLineKind::Added => patch.push('+'),
                    DiffLineKind::Deleted => patch.push('-'),
                    DiffLineKind::Unchanged => patch.push(' '),
                    DiffLineKind::Header => {}
                }
                patch.push_str(line.text);
                patch.push('\n');
            }
            (adds, dels, patch)
        }
        (None, None) => (0, 0, String::new()),
    }
}

fn compute_turn_summary(
    working_dir: &Path,
    snapshot: &PreTurnGitSnapshot,
) -> Option<aera_agent_chat::EditedFilesSummary> {
    if !snapshot.is_git_repository {
        return None;
    }
    let repo_root = resolve_git_root(working_dir)?;
    let working_dir = repo_root.as_path();

    let mut items: Vec<aera_agent_chat::EditedFileItem> = Vec::new();
    let mut created_files: Vec<String> = Vec::new();
    let mut modified_files: Vec<String> = Vec::new();
    let mut deleted_files: Vec<String> = Vec::new();
    let mut pre_turn_untracked_blobs: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut cached_patches: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut tracked_diff_paths: Vec<String> = Vec::new();

    if let Some(base_ref) = snapshot.base_commit_hash.as_deref()
        && let Some(raw_bytes) = run_git_bytes(
            working_dir,
            &["diff", "--raw", "-z", "--no-renames", base_ref],
            &[0],
        )
    {
        let raw_entries = parse_raw_diff_z(&raw_bytes);
        let numstat = run_git_bytes(
            working_dir,
            &["diff", "--numstat", "-z", "--no-renames", base_ref],
            &[0],
        )
        .map_or_default(|b| parse_numstat_z(&b));

        for (status_char, path) in raw_entries {
            if status_char == 'A' && snapshot.untracked_files.contains(&path) {
                let full_path = working_dir.join(&path);
                let current_ms = file_mtime_ms(&full_path).unwrap_or(0);
                let old_ms = snapshot
                    .untracked_mod_times_ms
                    .get(&path)
                    .copied()
                    .unwrap_or(0);
                let mut was_modified = current_ms > old_ms.saturating_add(500);
                if !was_modified
                    && let Some(old_sha) = snapshot.untracked_blob_hashes.get(&path)
                    && let Some(new_sha) =
                        run_git_string(working_dir, &["hash-object", "--", &path])
                {
                    was_modified = new_sha != *old_sha;
                }
                if was_modified {
                    if let Some(old_sha) = snapshot.untracked_blob_hashes.get(&path)
                        && let Some(old_bytes) =
                            run_git_bytes(working_dir, &["cat-file", "blob", old_sha], &[0])
                        && let Ok(new_bytes) = std::fs::read(&full_path)
                    {
                        if old_bytes != new_bytes {
                            modified_files.push(path.clone());
                            pre_turn_untracked_blobs.insert(path.clone(), old_sha.clone());
                            let (adds, dels, patch) =
                                build_text_file_patch(&path, Some(&old_bytes), Some(&new_bytes));
                            if !patch.is_empty() {
                                cached_patches.insert(path.clone(), patch);
                            }
                            items.push(aera_agent_chat::EditedFileItem {
                                path,
                                additions: adds,
                                deletions: dels,
                            });
                        }
                    } else {
                        modified_files.push(path.clone());
                        if let Some(old_sha) = snapshot.untracked_blob_hashes.get(&path) {
                            pre_turn_untracked_blobs.insert(path.clone(), old_sha.clone());
                        }
                        let (adds, dels) = numstat.get(&path).copied().unwrap_or((0, 0));
                        items.push(aera_agent_chat::EditedFileItem {
                            path: path.clone(),
                            additions: adds,
                            deletions: dels,
                        });
                        tracked_diff_paths.push(path);
                    }
                }
                continue;
            }

            let (adds, dels) = numstat.get(&path).copied().unwrap_or((0, 0));
            match status_char {
                'A' => created_files.push(path.clone()),
                'D' => deleted_files.push(path.clone()),
                _ => modified_files.push(path.clone()),
            }
            items.push(aera_agent_chat::EditedFileItem {
                path: path.clone(),
                additions: adds,
                deletions: dels,
            });
            tracked_diff_paths.push(path);
        }
    }

    if let Some(current_untracked) = list_untracked_files(working_dir) {
        let current_set: HashSet<String> = current_untracked.iter().cloned().collect();

        for path in &current_untracked {
            let full_path = working_dir.join(path);
            if !snapshot.untracked_files.contains(path) {
                created_files.push(path.clone());
                let new_bytes = std::fs::read(&full_path).unwrap_or_default();
                let (adds, dels, patch) = build_text_file_patch(path, None, Some(&new_bytes));
                if !patch.is_empty() {
                    cached_patches.insert(path.clone(), patch);
                }
                items.push(aera_agent_chat::EditedFileItem {
                    path: path.clone(),
                    additions: adds,
                    deletions: dels,
                });
            } else if let Some(old_sha) = snapshot.untracked_blob_hashes.get(path) {
                let current_ms = file_mtime_ms(&full_path).unwrap_or(0);
                let old_ms = snapshot
                    .untracked_mod_times_ms
                    .get(path)
                    .copied()
                    .unwrap_or(0);
                let mut changed = current_ms > old_ms.saturating_add(500);
                if !changed
                    && let Some(new_sha) = run_git_string(working_dir, &["hash-object", "--", path])
                {
                    changed = new_sha != *old_sha;
                }
                if changed
                    && let Some(old_bytes) =
                        run_git_bytes(working_dir, &["cat-file", "blob", old_sha], &[0])
                    && let Ok(new_bytes) = std::fs::read(&full_path)
                    && old_bytes != new_bytes
                {
                    modified_files.push(path.clone());
                    pre_turn_untracked_blobs.insert(path.clone(), old_sha.clone());
                    let (adds, dels, patch) =
                        build_text_file_patch(path, Some(&old_bytes), Some(&new_bytes));
                    if !patch.is_empty() {
                        cached_patches.insert(path.clone(), patch);
                    }
                    items.push(aera_agent_chat::EditedFileItem {
                        path: path.clone(),
                        additions: adds,
                        deletions: dels,
                    });
                }
            }
        }

        let tracked_seen: HashSet<String> = items.iter().map(|i| i.path.clone()).collect();
        for old_path in &snapshot.untracked_files {
            if current_set.contains(old_path) || tracked_seen.contains(old_path) {
                continue;
            }
            if working_dir.join(old_path).exists() {
                continue;
            }
            deleted_files.push(old_path.clone());
            let mut dels = 0usize;
            if let Some(old_sha) = snapshot.untracked_blob_hashes.get(old_path) {
                pre_turn_untracked_blobs.insert(old_path.clone(), old_sha.clone());
                if let Some(old_bytes) =
                    run_git_bytes(working_dir, &["cat-file", "blob", old_sha], &[0])
                {
                    let (_, d, patch) = build_text_file_patch(old_path, Some(&old_bytes), None);
                    dels = d;
                    if !patch.is_empty() {
                        cached_patches.insert(old_path.clone(), patch);
                    }
                }
            }
            items.push(aera_agent_chat::EditedFileItem {
                path: old_path.clone(),
                additions: 0,
                deletions: dels,
            });
        }
    }

    if items.is_empty() {
        return None;
    }

    let mut diff_chunks: Vec<String> = Vec::new();
    if let Some(base_ref) = snapshot.base_commit_hash.as_deref()
        && !tracked_diff_paths.is_empty()
    {
        tracked_diff_paths.sort();
        tracked_diff_paths.dedup();
        for chunk in tracked_diff_paths.chunks(200) {
            let mut args = vec!["diff", "-U3", "--no-renames", base_ref, "--"];
            for p in chunk {
                args.push(p.as_str());
            }
            if let Some(bytes) = run_git_bytes(working_dir, &args, &[0])
                && !bytes.is_empty()
            {
                diff_chunks.push(String::from_utf8_lossy(&bytes).into_owned());
            }
        }
    }
    for patch in cached_patches.into_values() {
        diff_chunks.push(patch);
    }

    let raw_diff = if diff_chunks.is_empty() {
        None
    } else {
        let mut combined = String::new();
        for chunk in diff_chunks {
            combined.push_str(&chunk);
            if !combined.ends_with('\n') {
                combined.push('\n');
            }
        }
        Some(combined)
    };

    let state = GitTurnState {
        base_commit_hash: snapshot.base_commit_hash.clone(),
        base_index_hash: snapshot.base_index_hash.clone(),
        post_turn_commit_hash: None,
        post_index_hash: None,
        saved_created_files: std::collections::BTreeMap::new(),
        pre_turn_untracked_blobs,
        created_files,
        modified_files,
        deleted_files,
    };

    Some(aera_agent_chat::EditedFilesSummary {
        files: items,
        raw_diff,
        fallback_diffs: Vec::new(),
        is_reverted: false,
        checkpoint_reverted: false,
        can_revert: state.has_revert_data(),
        backend_state: serde_json::to_value(&state).ok(),
    })
}

fn remove_empty_parent_dirs(file_path: &Path, root: &Path) {
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let mut cur = file_path.parent().map(Path::to_path_buf);
    while let Some(dir) = cur {
        let dir_canon = dir.canonicalize().unwrap_or_else(|_| dir.clone());
        if dir_canon == root_canon || !dir_canon.starts_with(&root_canon) {
            break;
        }
        let is_empty = std::fs::read_dir(&dir).is_ok_and(|mut entries| entries.next().is_none());
        if !is_empty || std::fs::remove_dir(&dir).is_err() {
            break;
        }
        cur = dir.parent().map(Path::to_path_buf);
    }
}

fn extract_diff_sections_for_paths(raw_diff: &str, target_paths: &[String]) -> Option<String> {
    if raw_diff.trim().is_empty() || target_paths.is_empty() {
        return None;
    }
    let wanted: HashSet<&str> = target_paths.iter().map(String::as_str).collect();
    let mut selected = String::new();
    let mut keep_current = false;

    for line in raw_diff.split_inclusive('\n') {
        if let Some(rest) = line.strip_prefix("diff --git ") {
            let (old_p, new_p) = parse_diff_git_header(rest.trim_end_matches(['\r', '\n']));
            keep_current = wanted.contains(old_p) || wanted.contains(new_p);
        }
        if keep_current {
            selected.push_str(line);
        }
    }

    (!selected.is_empty()).then_some(selected)
}

fn apply_diff_data(working_dir: &Path, raw_diff: &str) -> bool {
    let Ok(mut child) = Command::new("git")
        .arg("-C")
        .arg(working_dir)
        .args(["apply", "--whitespace=nowarn", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(raw_diff.as_bytes());
    }
    child.wait().is_ok_and(|s| s.success())
}

fn reset_index_paths(working_dir: &Path, index_ref: Option<&str>, paths: &[String]) {
    if paths.is_empty() {
        return;
    }
    let valid_ref = index_ref.filter(|r| {
        !r.is_empty() && run_git_bytes(working_dir, &["rev-parse", "--verify", r], &[0]).is_some()
    });
    for chunk in paths.chunks(200) {
        if let Some(r) = valid_ref {
            let mut args = vec!["reset", "-q", r, "--"];
            for p in chunk {
                args.push(p.as_str());
            }
            let _ = run_git_bytes(working_dir, &args, &[0]);
        } else {
            let mut args = vec!["rm", "--cached", "--ignore-unmatch", "-q", "--"];
            for p in chunk {
                args.push(p.as_str());
            }
            let _ = run_git_bytes(working_dir, &args, &[0]);
        }
    }
}

fn checkout_ref_paths(working_dir: &Path, commit_ref: &str, paths: &[String]) -> bool {
    let mut all_ok = true;
    for chunk in paths.chunks(200) {
        let mut args = vec!["checkout", commit_ref, "--"];
        for p in chunk {
            args.push(p.as_str());
        }
        if run_git_bytes(working_dir, &args, &[0]).is_none() {
            for p in chunk {
                if run_git_bytes(working_dir, &["checkout", commit_ref, "--", p], &[0]).is_none() {
                    all_ok = false;
                }
            }
        }
    }
    all_ok
}

fn revert_turn_with_git(
    working_dir: Option<&Path>,
    summary: &mut aera_agent_chat::EditedFilesSummary,
) -> bool {
    if summary.is_reverted {
        return false;
    }
    let Some(root) = working_dir.filter(|p| p.exists()) else {
        return false;
    };

    let mut state = GitTurnState::from_summary(summary);
    if state.base_commit_hash.is_none() && !summary.fallback_diffs.is_empty() {
        let mut ok = true;
        for diff in summary.fallback_diffs.iter().rev() {
            let rel = aera_agent_chat::turn_diff::normalize_rel_path(&diff.path, Some(root));
            let full = root.join(&rel);
            match &diff.old_text {
                Some(old_text) => {
                    if let Some(parent) = full.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::write(&full, old_text.as_bytes()).is_err() {
                        ok = false;
                    }
                }
                None => {
                    if full.exists() {
                        if let Ok(bytes) = std::fs::read(&full) {
                            state
                                .saved_created_files
                                .insert(rel, SavedFileContent::from_bytes(&bytes));
                        }
                        if std::fs::remove_file(&full).is_err() {
                            ok = false;
                        } else {
                            remove_empty_parent_dirs(&full, root);
                        }
                    }
                }
            }
        }
        state.save_into(summary);
        if ok {
            summary.is_reverted = true;
        }
        return ok;
    }

    let Some(resolved_root) = resolve_git_root(root) else {
        return false;
    };
    let base_ref = state
        .base_commit_hash
        .clone()
        .unwrap_or_else(|| "HEAD".to_string());

    let mut to_delete: std::collections::BTreeSet<String> =
        state.created_files.iter().cloned().collect();
    let mut to_restore: std::collections::BTreeSet<String> = state
        .modified_files
        .iter()
        .chain(state.deleted_files.iter())
        .cloned()
        .collect();

    if to_delete.is_empty() && to_restore.is_empty() && !summary.files.is_empty() {
        for item in &summary.files {
            if let Some(out) = run_git_string(&resolved_root, &["ls-tree", &base_ref, &item.path])
                && !out.is_empty()
            {
                to_restore.insert(item.path.clone());
            } else {
                to_delete.insert(item.path.clone());
            }
        }
    }

    let has_tracked_to_restore = to_restore
        .iter()
        .any(|p| !state.pre_turn_untracked_blobs.contains_key(p));

    if has_tracked_to_restore {
        let base_tree_ref = format!("{base_ref}^{{tree}}");
        if run_git_bytes(
            &resolved_root,
            &["rev-parse", "--verify", "-q", &base_tree_ref],
            &[0],
        )
        .is_none()
        {
            return false;
        }
    }

    for rel in &to_restore {
        if let Some(blob_sha) = state.pre_turn_untracked_blobs.get(rel)
            && run_git_bytes(&resolved_root, &["cat-file", "-e", blob_sha], &[0]).is_none()
        {
            return false;
        }
    }

    if has_tracked_to_restore
        && state.post_turn_commit_hash.is_none()
        && let Some(post_hash) = run_git_string(&resolved_root, &["stash", "create"])
        && !post_hash.is_empty()
    {
        state.post_index_hash = run_git_string(
            &resolved_root,
            &["rev-parse", "--verify", &format!("{post_hash}^2")],
        );
        state.post_turn_commit_hash = Some(post_hash);
    }

    let mut all_ok = true;
    let mut paths_to_unstage: Vec<String> = Vec::new();

    for rel in &to_delete {
        let full = resolved_root.join(rel);
        if full.exists() {
            if let Ok(bytes) = std::fs::read(&full) {
                state
                    .saved_created_files
                    .insert(rel.clone(), SavedFileContent::from_bytes(&bytes));
            }
            if std::fs::remove_file(&full).is_err() {
                all_ok = false;
            } else {
                remove_empty_parent_dirs(&full, &resolved_root);
            }
        }
        paths_to_unstage.push(rel.clone());
    }

    let blob_paths: Vec<String> = state.pre_turn_untracked_blobs.keys().cloned().collect();
    for rel in blob_paths {
        if !to_restore.remove(&rel) {
            continue;
        }
        let Some(blob_sha) = state.pre_turn_untracked_blobs.get(&rel).cloned() else {
            continue;
        };
        let full = resolved_root.join(&rel);
        if full.exists()
            && let Ok(bytes) = std::fs::read(&full)
        {
            state
                .saved_created_files
                .insert(rel.clone(), SavedFileContent::from_bytes(&bytes));
        }
        if let Some(restored_bytes) =
            run_git_bytes(&resolved_root, &["cat-file", "blob", &blob_sha], &[0])
        {
            if let Some(parent) = full.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if std::fs::write(&full, restored_bytes).is_err() {
                all_ok = false;
            }
        } else {
            all_ok = false;
        }
        paths_to_unstage.push(rel);
    }

    if !paths_to_unstage.is_empty() {
        let idx_ref = state.base_index_hash.as_deref().or(Some("HEAD"));
        reset_index_paths(&resolved_root, idx_ref, &paths_to_unstage);
    }

    if !to_restore.is_empty() {
        let sorted: Vec<String> = to_restore.into_iter().collect();
        if !checkout_ref_paths(&resolved_root, &base_ref, &sorted) {
            all_ok = false;
        } else if state.base_index_hash.as_deref() != Some(base_ref.as_str()) {
            let idx_ref = state.base_index_hash.as_deref().or(Some("HEAD"));
            reset_index_paths(&resolved_root, idx_ref, &sorted);
        }
    }

    state.save_into(summary);
    if all_ok {
        summary.is_reverted = true;
    }
    all_ok
}

fn restore_turn_with_git(
    working_dir: Option<&Path>,
    summary: &mut aera_agent_chat::EditedFilesSummary,
) -> bool {
    if !summary.is_reverted {
        return false;
    }
    let Some(root) = working_dir.filter(|p| p.exists()) else {
        return false;
    };

    let state = GitTurnState::from_summary(summary);
    if state.base_commit_hash.is_none() && !summary.fallback_diffs.is_empty() {
        let mut ok = true;
        for diff in &summary.fallback_diffs {
            let rel = aera_agent_chat::turn_diff::normalize_rel_path(&diff.path, Some(root));
            let full = root.join(&rel);
            if let Some(parent) = full.parent()
                && std::fs::create_dir_all(parent).is_err()
            {
                ok = false;
                continue;
            }
            if std::fs::write(&full, diff.new_text.as_bytes()).is_err() {
                ok = false;
            }
        }
        if ok {
            summary.is_reverted = false;
        }
        return ok;
    }

    let Some(resolved_root) = resolve_git_root(root) else {
        return false;
    };

    let tracked_modified: Vec<String> = state
        .modified_files
        .iter()
        .filter(|p| {
            !state.created_files.contains(*p) && !state.pre_turn_untracked_blobs.contains_key(*p)
        })
        .cloned()
        .collect();

    let mut tracked_patch_fallback: Option<String> = None;
    if !tracked_modified.is_empty() {
        let post_exists = state.post_turn_commit_hash.as_deref().is_some_and(|h| {
            !h.is_empty() && run_git_bytes(&resolved_root, &["cat-file", "-e", h], &[0]).is_some()
        });
        if !post_exists {
            let Some(raw_diff) = summary.raw_diff.as_deref() else {
                return false;
            };
            let Some(patch) = extract_diff_sections_for_paths(raw_diff, &tracked_modified) else {
                return false;
            };
            tracked_patch_fallback = Some(patch);
        }
    }

    let mut did_restore = false;
    let mut all_ok = true;

    if let Some(patch) = tracked_patch_fallback {
        if apply_diff_data(&resolved_root, &patch) {
            did_restore = true;
        } else {
            return false;
        }
    } else if !tracked_modified.is_empty()
        && let Some(post_hash) = state.post_turn_commit_hash.as_deref()
        && !post_hash.is_empty()
    {
        if checkout_ref_paths(&resolved_root, post_hash, &tracked_modified) {
            did_restore = true;
            if state.post_index_hash.as_deref() != Some(post_hash) {
                reset_index_paths(
                    &resolved_root,
                    state.post_index_hash.as_deref(),
                    &tracked_modified,
                );
            }
        } else {
            all_ok = false;
        }
    }

    if !state.saved_created_files.is_empty() {
        for (rel, content) in &state.saved_created_files {
            let full = resolved_root.join(rel);
            if let Some(parent) = full.parent()
                && std::fs::create_dir_all(parent).is_err()
            {
                all_ok = false;
                continue;
            }
            if std::fs::write(&full, content.to_bytes()).is_err() {
                all_ok = false;
            } else {
                did_restore = true;
            }
        }
    }

    if !state.deleted_files.is_empty() {
        for del in &state.deleted_files {
            let full = resolved_root.join(del);
            if full.exists() {
                if std::fs::remove_file(&full).is_err() {
                    all_ok = false;
                } else {
                    remove_empty_parent_dirs(&full, &resolved_root);
                    did_restore = true;
                }
            } else {
                did_restore = true;
            }
        }
    }

    if !did_restore
        && all_ok
        && let Some(raw_diff) = summary.raw_diff.as_deref()
        && !raw_diff.is_empty()
    {
        did_restore = apply_diff_data(&resolved_root, raw_diff);
    }

    let ok = did_restore && all_ok;
    if ok {
        summary.is_reverted = false;
    }
    ok
}

impl aera_agent_chat::TurnDiffBackend for GitTurnDiffBackend {
    fn capture_snapshot(&self, working_dir: &Path) -> Option<aera_agent_chat::TurnDiffSnapshot> {
        capture_pre_turn_snapshot(working_dir).map(aera_agent_chat::TurnDiffSnapshot::new)
    }

    fn compute_summary(
        &self,
        working_dir: &Path,
        snapshot: &aera_agent_chat::TurnDiffSnapshot,
    ) -> Option<aera_agent_chat::EditedFilesSummary> {
        let git_snap = snapshot.downcast_ref::<PreTurnGitSnapshot>()?;
        compute_turn_summary(working_dir, git_snap)
    }

    fn revert_turn(
        &self,
        working_dir: Option<&Path>,
        summary: &mut aera_agent_chat::EditedFilesSummary,
    ) -> bool {
        revert_turn_with_git(working_dir, summary)
    }

    fn restore_turn(
        &self,
        working_dir: Option<&Path>,
        summary: &mut aera_agent_chat::EditedFilesSummary,
    ) -> bool {
        restore_turn_with_git(working_dir, summary)
    }

    fn load_patch(
        &self,
        working_dir: &Path,
        summary: &aera_agent_chat::EditedFilesSummary,
    ) -> Option<String> {
        let repo_root = resolve_git_root(working_dir)?;
        let state = GitTurnState::from_summary(summary);
        let base_ref = state.base_commit_hash?;
        let mut combined = String::new();
        for chunk in summary.files.chunks(200) {
            let mut args = vec!["diff", "-U3", "--no-renames", &base_ref, "--"];
            for f in chunk {
                args.push(f.path.as_str());
            }
            if let Some(bytes) = run_git_bytes(&repo_root, &args, &[0])
                && !bytes.is_empty()
            {
                combined.push_str(&String::from_utf8_lossy(&bytes));
                if !combined.ends_with('\n') {
                    combined.push('\n');
                }
            }
        }
        (!combined.is_empty()).then_some(combined)
    }

    fn snapshot_to_checkpoint(
        &self,
        snapshot: &aera_agent_chat::TurnDiffSnapshot,
    ) -> Option<serde_json::Value> {
        let git_snap = snapshot.downcast_ref::<PreTurnGitSnapshot>()?;
        if !git_snap.is_git_repository {
            return None;
        }
        serde_json::to_value(git_snap).ok()
    }

    fn restore_checkpoint(&self, working_dir: &Path, checkpoint: &serde_json::Value) -> bool {
        let Ok(git_snap) = serde_json::from_value::<PreTurnGitSnapshot>(checkpoint.clone()) else {
            return false;
        };
        restore_checkpoint_with_git(working_dir, &git_snap)
    }
}

fn remove_untracked_files_not_in(
    preserved: &std::collections::BTreeSet<String>,
    working_dir: &Path,
    root: &Path,
) -> bool {
    let Some(current_untracked) = list_untracked_files(working_dir) else {
        return false;
    };
    let mut all_ok = true;
    for rel in current_untracked {
        if preserved.contains(&rel) {
            continue;
        }
        let full = root.join(&rel);
        if full.exists() {
            if std::fs::remove_file(&full).is_err() {
                all_ok = false;
            } else {
                remove_empty_parent_dirs(&full, root);
            }
        }
    }
    all_ok
}

fn restore_checkpoint_with_git(working_dir: &Path, snapshot: &PreTurnGitSnapshot) -> bool {
    if !snapshot.is_git_repository {
        return false;
    }
    let Some(resolved_root) = resolve_git_root(working_dir) else {
        return false;
    };
    let Some(base_ref) = snapshot
        .base_commit_hash
        .as_deref()
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    let tree_ref = format!("{base_ref}^{{tree}}");
    let has_base_tree = run_git_bytes(
        &resolved_root,
        &["rev-parse", "--verify", "-q", &tree_ref],
        &[0],
    )
    .is_some();
    if !has_base_tree && base_ref != "HEAD" {
        return false;
    }

    for blob_sha in snapshot.untracked_blob_hashes.values() {
        if run_git_bytes(&resolved_root, &["cat-file", "-e", blob_sha], &[0]).is_none() {
            return false;
        }
    }

    let mut all_ok = true;

    if !remove_untracked_files_not_in(&snapshot.untracked_files, &resolved_root, &resolved_root) {
        all_ok = false;
    }

    if has_base_tree {
        if run_git_bytes(
            &resolved_root,
            &["read-tree", "--reset", "-u", base_ref],
            &[0],
        )
        .is_none()
        {
            all_ok = false;
        } else if let Some(idx_hash) = snapshot
            .base_index_hash
            .as_deref()
            .filter(|h| !h.is_empty() && *h != base_ref)
        {
            let idx_tree = format!("{idx_hash}^{{tree}}");
            if run_git_bytes(
                &resolved_root,
                &["rev-parse", "--verify", "-q", &idx_tree],
                &[0],
            )
            .is_some()
                && run_git_bytes(&resolved_root, &["read-tree", "--reset", idx_hash], &[0])
                    .is_none()
            {
                all_ok = false;
            }
        }
    } else {
        if run_git_bytes(&resolved_root, &["read-tree", "--empty"], &[0]).is_none() {
            all_ok = false;
        }
        if !remove_untracked_files_not_in(&snapshot.untracked_files, &resolved_root, &resolved_root)
        {
            all_ok = false;
        }
    }

    for (rel, blob_sha) in &snapshot.untracked_blob_hashes {
        let Some(restored_bytes) =
            run_git_bytes(&resolved_root, &["cat-file", "blob", blob_sha], &[0])
        else {
            all_ok = false;
            continue;
        };
        let full = resolved_root.join(rel);
        if let Some(parent) = full.parent()
            && std::fs::create_dir_all(parent).is_err()
        {
            all_ok = false;
            continue;
        }
        if std::fs::write(&full, restored_bytes).is_err() {
            all_ok = false;
        }
    }

    all_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_unified_diff_into_multibuffer_and_files() {
        let diff = b"\
diff --git a/src/lib.rs b/src/lib.rs
index 1234567..89abcdef 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,4 @@
 fn hello() {
-    println!(\"old\");
+    println!(\"new\");
+    println!(\"extra\");
 }
";
        let (mb, files) = parse_diff_bytes(diff, &HashSet::new(), false);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "src/lib.rs");
        assert_eq!(files[0].additions, 2);
        assert_eq!(files[0].deletions, 1);
        assert_eq!(mb.excerpts.len(), 1);
        assert_eq!(mb.total_lines(), 5);
        let hunk = mb.excerpts[0].hunk.as_ref().expect("hunk exists");
        assert_eq!(hunk.old_range, 1..4);
        assert_eq!(hunk.new_range, 1..5);
        let buf = mb.buffer(mb.excerpts[0].buffer_id).expect("buf exists");
        assert!(!buf.is_full_file);
    }

    #[test]
    fn parses_single_line_replacement_with_word_diff() {
        let diff = b"\
diff --git a/src/lib.rs b/src/lib.rs
index 1234567..89abcdef 100644
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,3 @@
 fn hello() {
-    let count = 1;
+    let total = 1;
 }
";
        let (mb, _) = parse_diff_bytes(diff, &HashSet::new(), false);
        let hunk = mb.excerpts[0].hunk.as_ref().expect("hunk exists");
        let del = hunk.line(1).expect("del line");
        let add = hunk.line(2).expect("add line");
        assert_eq!(del.word_diff_ranges.len(), 1);
        assert_eq!(add.word_diff_ranges.len(), 1);
        assert_eq!(&del.text[del.word_diff_ranges[0].clone()], "count");
        assert_eq!(&add.text[add.word_diff_ranges[0].clone()], "total");
    }

    #[test]
    fn parses_diff_paths_with_spaces() {
        let diff = b"\
diff --git a/docs/my notes b/draft.txt b/docs/my notes b/draft.txt
index 1234567..89abcdef 100644
--- a/docs/my notes b/draft.txt
+++ b/docs/my notes b/draft.txt
@@ -1,1 +1,2 @@
 hello
+world
";
        let (mb, files) = parse_diff_bytes(diff, &HashSet::new(), false);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "docs/my notes b/draft.txt");
        assert_eq!(
            mb.excerpts[0].file_path.as_ref(),
            "docs/my notes b/draft.txt"
        );
    }

    #[test]
    fn parses_hunk_lines_starting_with_triple_plus_or_minus() {
        let diff = b"\
diff --git a/README.md b/README.md
index 1234567..89abcdef 100644
--- a/README.md
+++ b/README.md
@@ -1,2 +1,2 @@
--- old heading
+++ b/nested/diff
 context
";
        let (mb, files) = parse_diff_bytes(diff, &HashSet::new(), false);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].additions, 1);
        assert_eq!(files[0].deletions, 1);
        let hunk = mb.excerpts[0].hunk.as_ref().expect("hunk exists");
        assert_eq!(hunk.line_count(), 3);
        assert_eq!(hunk.line(0).expect("l0").kind, DiffLineKind::Deleted);
        assert_eq!(hunk.line(0).expect("l0").text, "-- old heading");
        assert_eq!(hunk.line(1).expect("l1").kind, DiffLineKind::Added);
        assert_eq!(hunk.line(1).expect("l1").text, "++ b/nested/diff");
    }

    #[test]
    fn turn_summary_tracks_modified_created_deleted_and_undo_redo() {
        use aera_agent_chat::TurnDiffBackend as _;

        let repo = std::env::temp_dir().join(format!(
            "aera-turn-diff-undo-redo-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(repo.join("sub")).expect("mkdir sub");
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .output()
                .expect("run git");
            assert!(out.status.success(), "git {args:?} failed");
        };
        run(&["init"]);
        std::fs::write(repo.join("tracked.txt"), "line1\nline2\n").expect("write");
        std::fs::write(repo.join("sub/del.txt"), "bye\n").expect("write");
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);

        std::fs::write(repo.join("tracked.txt"), "line1\npre-turn-dirty\n").expect("write dirty");
        std::fs::write(repo.join("pre_untracked.txt"), "before\n").expect("write untracked");

        let backend = GitTurnDiffBackend;
        let snapshot = backend.capture_snapshot(&repo).expect("git snapshot");

        std::fs::write(
            repo.join("tracked.txt"),
            "line1\npre-turn-dirty\nturn-added\n",
        )
        .expect("modify tracked");
        std::fs::write(repo.join("pre_untracked.txt"), "before\nafter\n")
            .expect("modify untracked");
        std::fs::create_dir_all(repo.join("nested/dir")).expect("mkdir nested");
        std::fs::write(repo.join("nested/dir/created.rs"), "fn main() {}\n").expect("create file");
        std::fs::remove_file(repo.join("sub/del.txt")).expect("delete tracked");

        let mut summary = backend.compute_summary(&repo, &snapshot).expect("summary");
        let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"tracked.txt"));
        assert!(paths.contains(&"pre_untracked.txt"));
        assert!(paths.contains(&"nested/dir/created.rs"));
        assert!(paths.contains(&"sub/del.txt"));

        let raw_diff = summary.raw_diff.as_deref().expect("raw_diff");
        let (mb, files) = parse_diff_bytes(raw_diff.as_bytes(), &HashSet::new(), false);
        assert_eq!(files.len(), 4);
        assert!(!mb.excerpts.is_empty());

        assert!(backend.revert_turn(Some(&repo), &mut summary));
        assert!(summary.is_reverted);
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
            "line1\npre-turn-dirty\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("pre_untracked.txt")).expect("read"),
            "before\n"
        );
        assert!(!repo.join("nested/dir/created.rs").exists());
        assert!(!repo.join("nested").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("sub/del.txt")).expect("read"),
            "bye\n"
        );

        assert!(backend.restore_turn(Some(&repo), &mut summary));
        assert!(!summary.is_reverted);
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
            "line1\npre-turn-dirty\nturn-added\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("pre_untracked.txt")).expect("read"),
            "before\nafter\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("nested/dir/created.rs")).expect("read"),
            "fn main() {}\n"
        );
        assert!(!repo.join("sub/del.txt").exists());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn turn_summary_preserves_index_handles_staged_untracked_rename_and_raw_diff_fallback() {
        use aera_agent_chat::TurnDiffBackend as _;

        let repo = std::env::temp_dir().join(format!(
            "aera-turn-diff-edge-cases-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).expect("mkdir");
        let run = |args: &[&str]| -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        run(&["init"]);
        std::fs::write(repo.join("tracked.txt"), "base\n").expect("write");
        std::fs::write(repo.join("rename_old.txt"), "rename body\n").expect("write");
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);

        // Pre-turn: tracked.txt has unstaged edits, and staged_untracked.txt is untracked.
        std::fs::write(repo.join("tracked.txt"), "base\npre-turn-unstaged\n").expect("dirty");
        std::fs::write(repo.join("staged_untracked.txt"), "pre-untracked\n").expect("untracked");

        let backend = GitTurnDiffBackend;
        let snapshot = backend.capture_snapshot(&repo).expect("snapshot");

        // Turn:
        // 1. Modifies dirty tracked.txt (unstaged).
        // 2. Modifies staged_untracked.txt AND stages it (`git add`).
        // 3. Creates created_staged.txt AND stages it (`git add`).
        // 4. Renames rename_old.txt -> rename_new.txt via `git mv`.
        std::fs::write(
            repo.join("tracked.txt"),
            "base\npre-turn-unstaged\nturn-edit\n",
        )
        .expect("modify tracked");
        std::fs::write(
            repo.join("staged_untracked.txt"),
            "pre-untracked\nturn-untracked-edit\n",
        )
        .expect("modify untracked");
        std::fs::write(repo.join("created_staged.txt"), "brand new\n").expect("create");
        run(&["add", "staged_untracked.txt", "created_staged.txt"]);
        run(&["mv", "rename_old.txt", "rename_new.txt"]);

        let mut summary = backend.compute_summary(&repo, &snapshot).expect("summary");
        let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"tracked.txt"));
        assert!(paths.contains(&"staged_untracked.txt"));
        assert!(paths.contains(&"created_staged.txt"));
        assert!(paths.contains(&"rename_old.txt"));
        assert!(paths.contains(&"rename_new.txt"));

        // Ensure staged_untracked.txt diff only contains the turn line, not pre-turn content.
        let raw_diff = summary.raw_diff.as_deref().expect("raw_diff");
        assert!(raw_diff.contains("+turn-untracked-edit"));
        assert!(!raw_diff.contains("+pre-untracked"));

        // Undo must restore all files on disk AND keep pre-turn index state (nothing newly staged).
        assert!(backend.revert_turn(Some(&repo), &mut summary));
        assert!(summary.is_reverted);
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
            "base\npre-turn-unstaged\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("staged_untracked.txt")).expect("read"),
            "pre-untracked\n"
        );
        assert!(!repo.join("created_staged.txt").exists());
        assert!(!repo.join("rename_new.txt").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("rename_old.txt")).expect("read"),
            "rename body\n"
        );
        assert_eq!(run(&["diff", "--cached", "--name-only"]).trim(), "");

        // Redo restores turn changes and preserves unstaged status for tracked.txt.
        assert!(backend.restore_turn(Some(&repo), &mut summary));
        assert!(!summary.is_reverted);
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
            "base\npre-turn-unstaged\nturn-edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("staged_untracked.txt")).expect("read"),
            "pre-untracked\nturn-untracked-edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("created_staged.txt")).expect("read"),
            "brand new\n"
        );
        assert!(!repo.join("rename_old.txt").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("rename_new.txt")).expect("read"),
            "rename body\n"
        );
        let staged_after_redo = run(&["diff", "--cached", "--name-only"]);
        assert!(!staged_after_redo.contains("tracked.txt"));

        // Undo again, then simulate pruned post_turn_commit_hash -> must fall back to raw_diff.
        assert!(backend.revert_turn(Some(&repo), &mut summary));
        let mut state = GitTurnState::from_summary(&summary);
        state.post_turn_commit_hash = Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
        state.save_into(&mut summary);
        assert!(backend.restore_turn(Some(&repo), &mut summary));
        assert!(!summary.is_reverted);
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt")).expect("read"),
            "base\npre-turn-unstaged\nturn-edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("created_staged.txt")).expect("read"),
            "brand new\n"
        );

        // If neither post_turn_commit_hash nor raw_diff is usable, restore_turn must fail cleanly.
        assert!(backend.revert_turn(Some(&repo), &mut summary));
        let mut broken = summary.clone();
        let mut broken_state = GitTurnState::from_summary(&broken);
        broken_state.post_turn_commit_hash =
            Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
        broken_state.save_into(&mut broken);
        broken.raw_diff = None;
        assert!(!backend.restore_turn(Some(&repo), &mut broken));
        assert!(broken.is_reverted);

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn checkpoint_restores_full_working_tree_index_untracked_and_undo_restore() {
        use aera_agent_chat::TurnDiffBackend as _;

        let repo = std::env::temp_dir().join(format!(
            "aera-checkpoint-restore-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).expect("mkdir");
        let run = |args: &[&str]| -> String {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .output()
                .expect("run git");
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        run(&["init"]);
        std::fs::write(repo.join("committed.txt"), "v1\n").expect("write");
        std::fs::write(repo.join("staged_file.txt"), "s1\n").expect("write");
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);

        // Pre-checkpoint state:
        // - committed.txt has unstaged edit
        // - staged_file.txt has staged edit
        // - note.txt is untracked
        std::fs::write(repo.join("committed.txt"), "v1\ndirty-at-cp\n").expect("dirty");
        std::fs::write(repo.join("staged_file.txt"), "s1\nstaged-at-cp\n").expect("staged");
        run(&["add", "staged_file.txt"]);
        std::fs::write(repo.join("note.txt"), "untracked-at-cp\n").expect("untracked");

        let backend = GitTurnDiffBackend;
        let cp_snap = backend.capture_snapshot(&repo).expect("cp snapshot");
        let cp_json = backend
            .snapshot_to_checkpoint(&cp_snap)
            .expect("serialize cp");

        // Later turns + manual terminal edits mutate everything:
        std::fs::write(repo.join("committed.txt"), "v1\nlater-change\n").expect("modify");
        std::fs::write(repo.join("staged_file.txt"), "completely-overwritten\n").expect("modify");
        run(&["add", "committed.txt"]);
        std::fs::remove_file(repo.join("note.txt")).expect("delete untracked");
        std::fs::create_dir_all(repo.join("extra/sub")).expect("mkdir");
        std::fs::write(repo.join("extra/sub/temp.rs"), "pub fn tmp() {}\n").expect("create");

        // Capture pre-restore snapshot (for Undo Restore), then restore checkpoint.
        let pre_restore_snap = backend.capture_snapshot(&repo).expect("pre-restore");
        let pre_restore_json = backend
            .snapshot_to_checkpoint(&pre_restore_snap)
            .expect("pre-restore json");

        assert!(backend.restore_checkpoint(&repo, &cp_json));
        assert_eq!(
            std::fs::read_to_string(repo.join("committed.txt")).expect("read"),
            "v1\ndirty-at-cp\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("staged_file.txt")).expect("read"),
            "s1\nstaged-at-cp\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("note.txt")).expect("read"),
            "untracked-at-cp\n"
        );
        assert!(!repo.join("extra/sub/temp.rs").exists());
        assert!(!repo.join("extra").exists());
        // Exact staging area must also match checkpoint (staged_file.txt staged, committed.txt unstaged).
        assert_eq!(
            run(&["diff", "--cached", "--name-only"]).trim(),
            "staged_file.txt"
        );

        // Undo Restore must bring back the post-turn state cleanly.
        assert!(backend.restore_checkpoint(&repo, &pre_restore_json));
        assert_eq!(
            std::fs::read_to_string(repo.join("committed.txt")).expect("read"),
            "v1\nlater-change\n"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("staged_file.txt")).expect("read"),
            "completely-overwritten\n"
        );
        assert!(!repo.join("note.txt").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("extra/sub/temp.rs")).expect("read"),
            "pub fn tmp() {}\n"
        );
        assert_eq!(
            run(&["diff", "--cached", "--name-only"]).trim(),
            "committed.txt
staged_file.txt"
        );

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn turn_diff_and_checkpoint_work_when_working_dir_is_repo_subdirectory() {
        use aera_agent_chat::TurnDiffBackend as _;

        let repo = std::env::temp_dir().join(format!(
            "aera-subdir-turn-diff-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&repo);
        let subdir = repo.join("packages/app");
        std::fs::create_dir_all(&subdir).expect("mkdir subdir");
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .output()
                .expect("run git");
            assert!(out.status.success(), "git {args:?} failed");
        };
        run(&["init"]);
        std::fs::write(subdir.join("main.rs"), "fn a() {}\n").expect("write");
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);

        let backend = GitTurnDiffBackend;
        let snapshot = backend.capture_snapshot(&subdir).expect("snapshot");
        let cp = backend.snapshot_to_checkpoint(&snapshot).expect("cp");

        std::fs::write(subdir.join("main.rs"), "fn a() {}\nfn b() {}\n").expect("modify");
        std::fs::write(subdir.join("extra.rs"), "pub fn x() {}\n").expect("create");

        let mut summary = backend
            .compute_summary(&subdir, &snapshot)
            .expect("summary");
        let paths: Vec<&str> = summary.files.iter().map(|f| f.path.as_str()).collect();
        assert!(paths.contains(&"packages/app/main.rs"));
        assert!(paths.contains(&"packages/app/extra.rs"));

        assert!(backend.revert_turn(Some(&subdir), &mut summary));
        assert!(summary.is_reverted);
        assert_eq!(
            std::fs::read_to_string(subdir.join("main.rs")).expect("read main.rs"),
            "fn a() {}\n"
        );
        assert!(!subdir.join("extra.rs").exists());

        assert!(backend.restore_turn(Some(&subdir), &mut summary));
        assert!(!summary.is_reverted);
        assert_eq!(
            std::fs::read_to_string(subdir.join("main.rs")).expect("read main.rs"),
            "fn a() {}\nfn b() {}\n"
        );
        assert!(subdir.join("extra.rs").exists());

        assert!(backend.restore_checkpoint(&subdir, &cp));
        assert_eq!(
            std::fs::read_to_string(subdir.join("main.rs")).expect("read main.rs"),
            "fn a() {}\n"
        );
        assert!(!subdir.join("extra.rs").exists());

        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn revert_aborts_atomically_on_missing_base_ref_and_restore_handles_binary_with_pruned_post_hash()
     {
        use aera_agent_chat::TurnDiffBackend as _;

        let repo = std::env::temp_dir().join(format!(
            "aera-atomic-binary-turn-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let _ = std::fs::remove_dir_all(&repo);
        std::fs::create_dir_all(&repo).expect("mkdir");
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .arg("-C")
                .arg(&repo)
                .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
                .args(args)
                .output()
                .expect("run git");
            assert!(out.status.success(), "git {args:?} failed");
        };
        run(&["init"]);
        std::fs::write(repo.join("tracked.txt"), "hello\n").expect("write");
        run(&["add", "."]);
        run(&["commit", "-m", "initial"]);

        let backend = GitTurnDiffBackend;
        let snapshot = backend.capture_snapshot(&repo).expect("snapshot");

        std::fs::write(repo.join("tracked.txt"), "hello\nworld\n").expect("modify");
        let bin_bytes: &[u8] = &[0x89, b'P', b'N', b'G', 0x00, 0x01, 0x02, 0xff];
        std::fs::write(repo.join("image.bin"), bin_bytes).expect("write binary");

        let mut summary = backend.compute_summary(&repo, &snapshot).expect("summary");

        // Corrupt base_commit_hash before revert: must fail cleanly without deleting image.bin.
        let mut broken = summary.clone();
        let mut broken_state = GitTurnState::from_summary(&broken);
        broken_state.base_commit_hash =
            Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
        broken_state.save_into(&mut broken);
        assert!(!backend.revert_turn(Some(&repo), &mut broken));
        assert!(!broken.is_reverted);
        assert!(repo.join("image.bin").exists());

        // Normal revert, then simulate pruned post_turn_commit_hash -> restore must recover both
        // tracked.txt (via raw_diff section) and binary image.bin (via saved_created_files).
        assert!(backend.revert_turn(Some(&repo), &mut summary));
        assert!(!repo.join("image.bin").exists());
        let mut state = GitTurnState::from_summary(&summary);
        state.post_turn_commit_hash = Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef".to_string());
        state.save_into(&mut summary);
        assert!(backend.restore_turn(Some(&repo), &mut summary));
        assert!(!summary.is_reverted);
        assert_eq!(
            std::fs::read_to_string(repo.join("tracked.txt")).expect("read tracked.txt"),
            "hello\nworld\n"
        );
        assert_eq!(
            std::fs::read(repo.join("image.bin")).expect("read image.bin"),
            bin_bytes
        );

        let _ = std::fs::remove_dir_all(&repo);
    }
}
