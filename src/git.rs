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
    let raw_bytes = read_repo_diff_bytes(repo_root);
    let ignored = query_check_ignore(repo_root, &raw_bytes);
    let (multi_buffer, files) = parse_diff_bytes(&raw_bytes, &ignored, false);
    GitRepoSnapshot {
        files,
        multi_buffer,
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

        if is_untracked && let Ok(out) = Command::new("git")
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

    raw_bytes
}

fn is_ignored_path(repo_path: &Path, rel_path: &str) -> bool {
    Command::new("git")
        .args(["check-ignore", "-q", "--no-index", "--", rel_path])
        .current_dir(repo_path)
        .status()
        .is_ok_and(|status| status.success())
}

fn query_check_ignore(repo_path: &Path, raw_bytes: &[u8]) -> HashSet<String> {
    let mut paths = Vec::new();
    for line in raw_bytes.split(|&b| b == b'\n') {
        if let Some(rest) = line.strip_prefix(b"diff --git ") {
            let line_str = std::str::from_utf8(rest).unwrap_or("");
            let mut parts = line_str.split_whitespace();
            let old_p = parts.next().unwrap_or("").trim_start_matches("a/");
            let new_p = parts.next().unwrap_or("").trim_start_matches("b/");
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
            lines: Vec::new(),
            hunks: Vec::new(),
            cur_hunk_lines: Vec::new(),
            cur_old_range: 0..0,
            cur_new_range: 0..0,
        }
    }

    fn flush_hunk(&mut self) {
        if !self.cur_hunk_lines.is_empty() {
            self.hunks.push(DiffHunk {
                old_range: self.cur_old_range.clone(),
                new_range: self.cur_new_range.clone(),
                lines: std::mem::take(&mut self.cur_hunk_lines),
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

            let mut parts = rest.split_whitespace();
            let old_p = parts.next().unwrap_or("").trim_start_matches("a/");
            let new_p = parts.next().unwrap_or("").trim_start_matches("b/");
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

        if line.starts_with("new file mode") {
            f.status = FileDiffStatus::Added;
            f.change_status = GitChangeStatus::Added;
        } else if line.starts_with("deleted file mode") {
            f.status = FileDiffStatus::Deleted;
            f.change_status = GitChangeStatus::Deleted;
        } else if line.starts_with("rename from ") {
            f.status = FileDiffStatus::Renamed;
            f.change_status = GitChangeStatus::Renamed;
        } else if line.starts_with("@@ ") {
            f.flush_hunk();
            if let Some((old_start, new_start)) = parse_hunk_header(line) {
                old_line_num = old_start as usize;
                new_line_num = new_start as usize;
                f.cur_old_range = old_line_num..old_line_num;
                f.cur_new_range = new_line_num..new_line_num;
            }
        } else if let Some(added) = line.strip_prefix('+')
            && !line.starts_with("+++")
        {
            let text = added.to_string();
            f.additions += 1;
            f.lines.push(text.clone());
            f.cur_hunk_lines.push(DiffLine {
                kind: DiffLineKind::Added,
                text,
                old_lineno: None,
                new_lineno: Some(new_line_num),
            });
            new_line_num += 1;
        } else if let Some(deleted) = line.strip_prefix('-')
            && !line.starts_with("---")
        {
            let text = deleted.to_string();
            f.deletions += 1;
            f.lines.push(text.clone());
            f.cur_hunk_lines.push(DiffLine {
                kind: DiffLineKind::Deleted,
                text,
                old_lineno: Some(old_line_num),
                new_lineno: None,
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
}
