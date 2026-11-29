use super::{
    Arc, Buffer, Command, ComparisonTarget, DiffHunk, DiffLineKind, DiffLineMeta, Excerpt,
    FileDiffStatus, FileDiskState, GitChangeStatus, GitChangedFile, GitRepoSnapshot, HashSet,
    MultiBuffer, Path, SingleFileDiff, Stdio, Write,
};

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

pub(super) fn parse_diff_git_header(rest: &str) -> (&str, &str) {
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
