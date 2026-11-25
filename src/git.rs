//! Git status and unified diff loading into [`aera_multibuffer::MultiBuffer`].

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use aera_multibuffer::{
    Buffer, DiffHunk, DiffLine, DiffLineKind, Excerpt, FileDiffStatus, MultiBuffer,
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
    let (multi_buffer, files) = parse_diff_bytes(&raw_bytes, &ignored, false);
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
    let buffers = mb.buffers.drain().map(|(_, buf)| buf).collect();
    let excerpts = std::mem::take(&mut mb.excerpts);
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
    status: FileDiffStatus,
    change_status: GitChangeStatus,
    additions: usize,
    deletions: usize,
    in_hunk: bool,
    lines: Vec<String>,
    hunks: Vec<DiffHunk>,
    cur_hunk_lines: Vec<DiffLine>,
    cur_old_range: std::ops::Range<usize>,
    cur_new_range: std::ops::Range<usize>,
}

impl CurrentFile {
    fn new(display_path: String) -> Self {
        Self {
            display_path,
            status: FileDiffStatus::Modified,
            change_status: GitChangeStatus::Modified,
            additions: 0,
            deletions: 0,
            in_hunk: false,
            lines: Vec::new(),
            hunks: Vec::new(),
            cur_hunk_lines: Vec::new(),
            cur_old_range: 0..0,
            cur_new_range: 0..0,
        }
    }

    fn flush_hunk(&mut self) {
        if !self.cur_hunk_lines.is_empty() {
            let mut lines = std::mem::take(&mut self.cur_hunk_lines);
            aera_multibuffer::process_word_diffs(&mut lines);
            self.hunks.push(DiffHunk {
                old_range: self.cur_old_range.clone(),
                new_range: self.cur_new_range.clone(),
                lines,
            });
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
            path: self.display_path.clone(),
            status: self.change_status,
            additions: self.additions,
            deletions: self.deletions,
        });

        let buffer = Buffer::new(
            self.display_path.clone(),
            self.lines,
            1,
            self.additions,
            self.deletions,
        );
        let buf_id = mb.add_buffer(buffer);

        for (idx, hunk) in self.hunks.into_iter().enumerate() {
            let hunk_line_count = hunk.lines.len();
            let mut excerpt = Excerpt::new(
                buf_id,
                self.display_path.clone(),
                self.status,
                0..hunk_line_count,
                Some(hunk),
                idx == 0,
            );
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
            let text = added.to_string();
            f.additions += 1;
            f.lines.push(text.clone());
            f.cur_hunk_lines.push(DiffLine {
                kind: DiffLineKind::Added,
                text,
                old_lineno: None,
                new_lineno: Some(new_line_num),
                word_diff_ranges: None,
            });
            new_line_num += 1;
        } else if let Some(deleted) = line.strip_prefix('-') {
            let text = deleted.to_string();
            f.deletions += 1;
            f.lines.push(text.clone());
            f.cur_hunk_lines.push(DiffLine {
                kind: DiffLineKind::Deleted,
                text,
                old_lineno: Some(old_line_num),
                new_lineno: None,
                word_diff_ranges: None,
            });
            old_line_num += 1;
        } else if let Some(ctx) = line.strip_prefix(' ') {
            let text = ctx.to_string();
            f.lines.push(text.clone());
            f.cur_hunk_lines.push(DiffLine {
                kind: DiffLineKind::Unchanged,
                text,
                old_lineno: Some(old_line_num),
                new_lineno: Some(new_line_num),
                word_diff_ranges: None,
            });
            old_line_num += 1;
            new_line_num += 1;
        }
    }

    if let Some(prev) = current_file.take() {
        prev.flush_into(&mut mb, &mut changed_files, default_collapsed);
    }
    (mb, changed_files)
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
        let del = &hunk.lines[1];
        let add = &hunk.lines[2];
        let del_ranges = del.word_diff_ranges.as_ref().expect("del word diff ranges");
        let add_ranges = add.word_diff_ranges.as_ref().expect("add word diff ranges");
        assert_eq!(del_ranges.len(), 1);
        assert_eq!(add_ranges.len(), 1);
        assert_eq!(&del.text[del_ranges[0].clone()], "count");
        assert_eq!(&add.text[add_ranges[0].clone()], "total");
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
        assert_eq!(mb.excerpts[0].file_path, "docs/my notes b/draft.txt");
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
        assert_eq!(hunk.lines.len(), 3);
        assert_eq!(hunk.lines[0].kind, DiffLineKind::Deleted);
        assert_eq!(hunk.lines[0].text, "-- old heading");
        assert_eq!(hunk.lines[1].kind, DiffLineKind::Added);
        assert_eq!(hunk.lines[1].text, "++ b/nested/diff");
    }
}
