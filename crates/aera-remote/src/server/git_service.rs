//! Server-side Git inspection, worktrees, commit history, and turn-diff service.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::protocol::rpc::{
    RemoteCommitFileChange, RemoteComparisonTarget, RemoteError, RemoteErrorCode, RemoteGitCommit,
    RemoteGitRef, RemoteGitRefType, RemoteTurnDiffFile, RemoteTurnDiffSummary,
    RemoteTurnFallbackDiff, RemoteTurnRevertOutcome, RemoteWorktree,
};

const BINARY_CHECK_LEN: u64 = 8192;
const HASH_OBJECT_CHUNK: usize = 200;
const CAT_FILE_STDIN_BUDGET: usize = 4096;

const LOG_FORMAT: &str = "--format=%x1e%H%x1f%h%x1f%P%x1f%an%x1f%ae%x1f%at%x1f%ad%x1f%s%x1f%b%x1f";
// Standard ISO C89 strftime specifiers only (`%-d` / `%e` fail in Windows CRT strftime).
const DATE_FORMAT: &str = "--date=format:%Y-%m-%d %H:%M";
const MONTH_NAMES: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

#[derive(Debug, Clone)]
pub struct RemoteGitService {
    remote_home: String,
}

impl RemoteGitService {
    #[must_use]
    pub fn new(remote_home: String) -> Self {
        Self { remote_home }
    }

    pub fn resolve_path(&self, raw: &str) -> Result<PathBuf, RemoteError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                "path must not be empty",
            ));
        }
        if trimmed == "~" {
            return Ok(PathBuf::from(&self.remote_home));
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return Ok(PathBuf::from(&self.remote_home).join(rest));
        }
        Ok(PathBuf::from(trimmed))
    }

    #[must_use]
    pub fn find_repo_root(&self, dir: &str) -> Option<String> {
        let path = self.resolve_path(dir).ok()?;
        let root = resolve_git_root(&path)?;
        Some(root.to_string_lossy().into_owned())
    }

    pub fn load_snapshot_bytes(
        &self,
        repo_root: &str,
        target: &RemoteComparisonTarget,
    ) -> Result<Vec<u8>, RemoteError> {
        let root = self.resolve_path(repo_root)?;
        let raw_bytes = match target {
            RemoteComparisonTarget::Head => read_repo_diff_bytes(&root),
            RemoteComparisonTarget::Branch(branch) => read_branch_diff_bytes(&root, branch),
            RemoteComparisonTarget::Commit(hash) => {
                let raw = Command::new("git")
                    .args(["show", "--format=", "--patch", "-m", "--first-parent", hash])
                    .current_dir(&root)
                    .output()
                    .ok()
                    .filter(|out| out.status.success())
                    .map_or_default(|out| out.stdout);
                return Ok(raw);
            }
        };

        let ignored = query_check_ignore(&root, &raw_bytes);
        if ignored.is_empty() {
            return Ok(raw_bytes);
        }
        Ok(strip_ignored_diff_sections(&raw_bytes, &ignored))
    }

    pub fn load_file_diff_bytes(
        &self,
        repo_root: &str,
        rel_path: &str,
    ) -> Result<Vec<u8>, RemoteError> {
        let root = self.resolve_path(repo_root)?;
        if is_ignored_path(&root, rel_path) {
            return Ok(Vec::new());
        }

        let mut raw_bytes = Command::new("git")
            .args(["diff", "HEAD", "--", rel_path])
            .current_dir(&root)
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map_or_default(|out| out.stdout);

        if raw_bytes.is_empty() {
            let is_untracked = Command::new("git")
                .args([
                    "ls-files",
                    "--others",
                    "--exclude-standard",
                    "-z",
                    "--",
                    rel_path,
                ])
                .current_dir(&root)
                .output()
                .is_ok_and(|out| out.status.success() && !out.stdout.is_empty());

            if is_untracked {
                append_untracked_file_diff_bytes(&root, rel_path, &mut raw_bytes);
            }
        }

        Ok(raw_bytes)
    }

    pub fn load_branch_metadata(
        &self,
        repo_root: &str,
    ) -> Result<(String, Vec<String>, Vec<RemoteWorktree>), RemoteError> {
        let root = self.resolve_path(repo_root)?;
        let current_branch = Command::new("git")
            .args(["rev-parse", "--abbrev-ref", "HEAD"])
            .current_dir(&root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty() && s != "HEAD")
            .unwrap_or_else(|| {
                Command::new("git")
                    .args(["rev-parse", "--short", "HEAD"])
                    .current_dir(&root)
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
            .current_dir(&root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map_or_else(Vec::new, |o| {
                String::from_utf8_lossy(&o.stdout)
                    .lines()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                    .map(ToOwned::to_owned)
                    .collect()
            });

        let worktrees = Command::new("git")
            .args(["worktree", "list", "--porcelain"])
            .current_dir(&root)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map_or_else(Vec::new, |o| {
                parse_worktrees_porcelain(&String::from_utf8_lossy(&o.stdout))
            });

        Ok((current_branch, local_branches, worktrees))
    }

    pub fn create_worktree(
        &self,
        repo_root: &str,
        branch: &str,
        base_ref: Option<&str>,
    ) -> Result<String, RemoteError> {
        let branch = branch.trim();
        if branch.is_empty() {
            return Err(RemoteError::new(
                RemoteErrorCode::Internal,
                "Branch name is required",
            ));
        }
        let root = self.resolve_path(repo_root)?;
        let repo_name = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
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

        let target_dir = PathBuf::from(&self.remote_home)
            .join("aera")
            .join("worktrees")
            .join(repo_name)
            .join(sanitized_branch);

        if let Some(parent) = target_dir.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed creating worktree parent dir: {e}"),
                )
            })?;
        }

        let branch_exists = Command::new("git")
            .args([
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ])
            .current_dir(&root)
            .status()
            .is_ok_and(|s| s.success());

        let mut cmd = Command::new("git");
        cmd.current_dir(&root);
        let target_str = target_dir.to_string_lossy().into_owned();
        if branch_exists {
            cmd.args(["worktree", "add", &target_str, branch]);
        } else {
            cmd.args(["worktree", "add", "-b", branch, &target_str]);
            if let Some(base) = base_ref.map(str::trim).filter(|s| !s.is_empty()) {
                cmd.arg(base);
            }
        }

        let out = cmd.output().map_err(|e| {
            RemoteError::new(
                RemoteErrorCode::Internal,
                format!("failed running git worktree add: {e}"),
            )
        })?;
        if out.status.success() {
            let resolved = target_dir.canonicalize().unwrap_or(target_dir);
            Ok(resolved.to_string_lossy().into_owned())
        } else {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(RemoteError::new(
                RemoteErrorCode::Internal,
                if msg.is_empty() {
                    "Failed to create worktree".to_string()
                } else {
                    msg
                },
            ))
        }
    }

    pub fn remove_worktree(
        &self,
        repo_root: &str,
        worktree_path: &str,
        force: bool,
    ) -> Result<(), RemoteError> {
        let root = self.resolve_path(repo_root)?;
        let wt = self.resolve_path(worktree_path)?;
        let path_str = wt.to_string_lossy().into_owned();
        let mut args = vec!["worktree", "remove"];
        if force {
            args.push("--force");
        }
        args.push(&path_str);

        let out = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .map_err(|e| {
                RemoteError::new(
                    RemoteErrorCode::Internal,
                    format!("failed running git worktree remove: {e}"),
                )
            })?;
        if out.status.success() {
            Ok(())
        } else {
            let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
            Err(RemoteError::new(
                RemoteErrorCode::Internal,
                if msg.is_empty() {
                    "Failed to remove worktree".to_string()
                } else {
                    msg
                },
            ))
        }
    }

    pub fn read_commits(
        &self,
        repo_root: &str,
        skip: usize,
        limit: usize,
    ) -> Result<(Vec<RemoteGitCommit>, bool), RemoteError> {
        let root = self.resolve_path(repo_root)?;
        let refs_by_hash = fetch_refs_by_commit_hash(&root);
        let limit_str = limit.to_string();
        let skip_str = skip.to_string();
        let out = Command::new("git")
            .args([
                "log",
                "--all",
                "--topo-order",
                "-n",
                &limit_str,
                "--skip",
                &skip_str,
                "--shortstat",
                DATE_FORMAT,
                LOG_FORMAT,
            ])
            .current_dir(&root)
            .output()
            .ok();

        let Some(out) = out.filter(|o| o.status.success() && !o.stdout.is_empty()) else {
            return Ok((Vec::new(), false));
        };
        let commits = parse_log_bytes(&out.stdout, &refs_by_hash);
        let has_more = commits.len() >= limit;
        Ok((commits, has_more))
    }

    pub fn read_single_commit(
        &self,
        repo_root: &str,
        hash: &str,
        include_shortstat: bool,
    ) -> Result<Option<RemoteGitCommit>, RemoteError> {
        if hash.trim().is_empty() {
            return Ok(None);
        }
        let root = self.resolve_path(repo_root)?;
        let refs_by_hash = fetch_refs_by_commit_hash(&root);
        let mut args = vec!["log", "-n", "1", DATE_FORMAT, LOG_FORMAT];
        if include_shortstat {
            args.push("--shortstat");
        }
        args.push(hash);

        let out = Command::new("git")
            .args(args)
            .current_dir(&root)
            .output()
            .ok();
        let Some(out) = out.filter(|o| o.status.success() && !o.stdout.is_empty()) else {
            return Ok(None);
        };
        Ok(parse_log_bytes(&out.stdout, &refs_by_hash)
            .into_iter()
            .next())
    }

    pub fn search_commits(
        &self,
        repo_root: &str,
        query: &str,
        limit: usize,
    ) -> Result<(Vec<RemoteGitCommit>, bool), RemoteError> {
        if query.trim().is_empty() {
            return Ok((Vec::new(), false));
        }
        let root = self.resolve_path(repo_root)?;
        let refs_by_hash = fetch_refs_by_commit_hash(&root);
        let limit_str = limit.to_string();
        let grep_arg = format!("--grep={query}");

        let out = Command::new("git")
            .args([
                "log",
                "-n",
                &limit_str,
                &grep_arg,
                "-i",
                "--shortstat",
                DATE_FORMAT,
                LOG_FORMAT,
            ])
            .current_dir(&root)
            .output()
            .ok();

        let Some(out) = out.filter(|o| o.status.success() && !o.stdout.is_empty()) else {
            return Ok((Vec::new(), false));
        };
        let commits = parse_log_bytes(&out.stdout, &refs_by_hash);
        let has_more = commits.len() >= limit;
        Ok((commits, has_more))
    }

    pub fn read_commit_files(
        &self,
        repo_root: &str,
        hash: &str,
    ) -> Result<Vec<RemoteCommitFileChange>, RemoteError> {
        if hash.trim().is_empty() {
            return Ok(Vec::new());
        }
        let root = self.resolve_path(repo_root)?;
        let out = Command::new("git")
            .args([
                "diff-tree",
                "--no-commit-id",
                "-r",
                "--numstat",
                "--root",
                "-m",
                "--first-parent",
                hash,
            ])
            .current_dir(&root)
            .output()
            .ok();

        let Some(out) = out.filter(|o| o.status.success() && !o.stdout.is_empty()) else {
            return Ok(Vec::new());
        };
        Ok(parse_commit_files_numstat(&String::from_utf8_lossy(
            &out.stdout,
        )))
    }

    // --- Turn Diff RPCs ---

    pub fn turn_snapshot(&self, repo_root: &str) -> Result<Option<serde_json::Value>, RemoteError> {
        let root = self.resolve_path(repo_root)?;
        let snap = capture_pre_turn_snapshot(&root);
        Ok(snap.and_then(|s| serde_json::to_value(&s).ok()))
    }

    pub fn turn_diff(
        &self,
        repo_root: &str,
        pre_snapshot: &serde_json::Value,
    ) -> Result<Option<RemoteTurnDiffSummary>, RemoteError> {
        let root = self.resolve_path(repo_root)?;
        let Ok(snap) = serde_json::from_value::<PreTurnGitSnapshot>(pre_snapshot.clone()) else {
            return Ok(None);
        };
        Ok(compute_turn_summary(&root, &snap))
    }

    pub fn turn_revert(
        &self,
        repo_root: &str,
        backend_state: &serde_json::Value,
        is_reverted: bool,
        files: &[String],
        fallback_diffs: &[RemoteTurnFallbackDiff],
    ) -> Result<RemoteTurnRevertOutcome, RemoteError> {
        let root = self.resolve_path(repo_root)?;
        Ok(revert_turn_with_git(
            &root,
            backend_state,
            is_reverted,
            files,
            fallback_diffs,
        ))
    }

    pub fn turn_restore(
        &self,
        repo_root: &str,
        backend_state: &serde_json::Value,
        is_reverted: bool,
        raw_diff: Option<&str>,
        fallback_diffs: &[RemoteTurnFallbackDiff],
    ) -> Result<RemoteTurnRevertOutcome, RemoteError> {
        let root = self.resolve_path(repo_root)?;
        Ok(restore_turn_with_git(
            &root,
            backend_state,
            is_reverted,
            raw_diff,
            fallback_diffs,
        ))
    }

    pub fn turn_load_patch(
        &self,
        repo_root: &str,
        backend_state: &serde_json::Value,
        files: &[String],
    ) -> Result<Option<String>, RemoteError> {
        let root = self.resolve_path(repo_root)?;
        Ok(load_turn_patch(&root, backend_state, files))
    }

    pub fn turn_restore_checkpoint(
        &self,
        repo_root: &str,
        checkpoint: &serde_json::Value,
    ) -> Result<bool, RemoteError> {
        let root = self.resolve_path(repo_root)?;
        let Ok(snap) = serde_json::from_value::<PreTurnGitSnapshot>(checkpoint.clone()) else {
            return Ok(false);
        };
        Ok(restore_checkpoint_with_git(&root, &snap))
    }
}

// ---------------------------------------------------------------------------
// Diff & Worktree helpers
// ---------------------------------------------------------------------------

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
    let Ok(untracked_out) = Command::new("git")
        .args(["ls-files", "--others", "--exclude-standard", "-z"])
        .current_dir(repo_path)
        .output()
    else {
        return;
    };
    if !untracked_out.status.success() || untracked_out.stdout.is_empty() {
        return;
    }

    for raw_path in untracked_out.stdout.split(|&b| b == 0) {
        if raw_path.is_empty() {
            continue;
        }
        let Ok(file_path) = std::str::from_utf8(raw_path) else {
            continue;
        };
        append_untracked_file_diff_bytes(repo_path, file_path, raw_bytes);
    }
}

fn ensure_trailing_newline(raw_bytes: &mut Vec<u8>) {
    if !raw_bytes.is_empty() && !raw_bytes.ends_with(b"\n") {
        raw_bytes.push(b'\n');
    }
}

fn append_untracked_file_diff_bytes(repo_path: &Path, rel_path: &str, raw_bytes: &mut Vec<u8>) {
    let full_path = repo_path.join(rel_path);
    let Ok(meta) = std::fs::symlink_metadata(&full_path) else {
        return;
    };

    if meta.file_type().is_symlink() {
        if let Ok(target) = std::fs::read_link(&full_path) {
            ensure_trailing_newline(raw_bytes);
            let target_str = target.to_string_lossy();
            let _ = writeln!(raw_bytes, "diff --git a/{rel_path} b/{rel_path}");
            let _ = writeln!(raw_bytes, "new file mode 120000");
            let _ = writeln!(raw_bytes, "--- /dev/null");
            let _ = writeln!(raw_bytes, "+++ b/{rel_path}");
            let _ = writeln!(raw_bytes, "@@ -0,0 +1,1 @@");
            let _ = writeln!(raw_bytes, "+{target_str}");
            let _ = writeln!(raw_bytes, "\\ No newline at end of file");
        }
        return;
    }

    if !meta.is_file() {
        return;
    }

    let Ok(mut file) = std::fs::File::open(&full_path) else {
        return;
    };

    let initial_cap = usize::try_from(meta.len().min(BINARY_CHECK_LEN)).unwrap_or(0);
    let mut buf = Vec::with_capacity(initial_cap);
    if (&mut file)
        .take(BINARY_CHECK_LEN)
        .read_to_end(&mut buf)
        .is_err()
    {
        return;
    }

    let mut is_binary = buf.contains(&0);
    if !is_binary && buf.len() as u64 == BINARY_CHECK_LEN {
        let checked_len = buf.len();
        if file.read_to_end(&mut buf).is_err() {
            return;
        }
        is_binary = buf[checked_len..].contains(&0);
    }

    ensure_trailing_newline(raw_bytes);
    let _ = writeln!(raw_bytes, "diff --git a/{rel_path} b/{rel_path}");
    let _ = writeln!(raw_bytes, "new file mode 100644");

    if buf.is_empty() {
        return;
    }

    let text = if is_binary {
        None
    } else {
        std::str::from_utf8(&buf).ok()
    };

    let Some(text) = text else {
        let _ = writeln!(raw_bytes, "Binary files /dev/null and b/{rel_path} differ");
        return;
    };

    let has_trailing_nl = text.ends_with('\n');
    let body = text.strip_suffix('\n').unwrap_or(text);
    let line_count = body.split('\n').count();
    let _ = writeln!(raw_bytes, "--- /dev/null");
    let _ = writeln!(raw_bytes, "+++ b/{rel_path}");
    let _ = writeln!(raw_bytes, "@@ -0,0 +1,{line_count} @@");
    for line in body.split('\n') {
        raw_bytes.push(b'+');
        raw_bytes.extend_from_slice(line.as_bytes());
        raw_bytes.push(b'\n');
    }
    if !has_trailing_nl {
        raw_bytes.extend_from_slice(b"\\ No newline at end of file\n");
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

fn strip_ignored_diff_sections(raw_bytes: &[u8], ignored: &HashSet<String>) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw_bytes.len());
    let mut keep = true;
    for chunk in raw_bytes.split_inclusive(|&b| b == b'\n') {
        if let Some(rest) = chunk.strip_prefix(b"diff --git ") {
            let line_str = std::str::from_utf8(rest)
                .unwrap_or("")
                .trim_end_matches(['\r', '\n']);
            let (old_p, new_p) = parse_diff_git_header(line_str);
            keep = !ignored.contains(old_p) && !ignored.contains(new_p);
        }
        if keep {
            out.extend_from_slice(chunk);
        }
    }
    out
}

fn parse_worktrees_porcelain(raw: &str) -> Vec<RemoteWorktree> {
    let mut out = Vec::new();
    let mut cur_path: Option<String> = None;
    let mut cur_branch: Option<String> = None;
    let mut cur_head: Option<String> = None;
    let mut is_bare = false;

    let flush = |out: &mut Vec<RemoteWorktree>,
                 cur_path: &mut Option<String>,
                 cur_branch: &mut Option<String>,
                 cur_head: &mut Option<String>,
                 is_bare: &mut bool| {
        if let Some(path) = cur_path.take()
            && !*is_bare
        {
            let is_main = out.is_empty();
            let branch = cur_branch.take().unwrap_or_else(|| "HEAD".to_string());
            let head = cur_head.take();
            out.push(RemoteWorktree {
                path,
                branch: Some(branch),
                head,
                is_main,
            });
        } else {
            cur_branch.take();
            cur_head.take();
        }
        *is_bare = false;
    };

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush(
                &mut out,
                &mut cur_path,
                &mut cur_branch,
                &mut cur_head,
                &mut is_bare,
            );
            continue;
        }
        if let Some(p) = trimmed.strip_prefix("worktree ") {
            let pb = PathBuf::from(p);
            let resolved = pb.canonicalize().unwrap_or(pb);
            cur_path = Some(resolved.to_string_lossy().into_owned());
        } else if let Some(h) = trimmed.strip_prefix("HEAD ") {
            let h_trimmed = h.trim();
            if !h_trimmed.is_empty() {
                cur_head = Some(h_trimmed.to_string());
            }
        } else if let Some(b) = trimmed.strip_prefix("branch ") {
            let short = b.strip_prefix("refs/heads/").unwrap_or(b);
            cur_branch = Some(short.to_string());
        } else if trimmed == "detached" && cur_branch.is_none() {
            cur_branch = Some("detached".to_string());
        } else if trimmed == "bare" {
            is_bare = true;
        }
    }
    flush(
        &mut out,
        &mut cur_path,
        &mut cur_branch,
        &mut cur_head,
        &mut is_bare,
    );
    out
}

// ---------------------------------------------------------------------------
// History helpers
// ---------------------------------------------------------------------------

fn fetch_refs_by_commit_hash(repo_root: &Path) -> HashMap<String, Vec<RemoteGitRef>> {
    let mut result: HashMap<String, Vec<RemoteGitRef>> = HashMap::new();

    let current_head_ref = Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty());

    let output = Command::new("git")
        .args([
            "for-each-ref",
            "--format=%(objectname)%x1f%(refname:short)%x1f%(refname)",
            "refs/heads/",
            "refs/remotes/",
            "refs/tags/",
        ])
        .current_dir(repo_root)
        .output();

    let Ok(out) = output else {
        return result;
    };
    if !out.status.success() || out.stdout.is_empty() {
        return result;
    }

    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        let mut parts = line.splitn(3, '\x1f');
        let Some(hash) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(short_name) = parts.next().map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let Some(full_name) = parts.next().map(str::trim) else {
            continue;
        };
        if full_name.ends_with("/HEAD") {
            continue;
        }

        let ref_type = if full_name.starts_with("refs/tags/") {
            RemoteGitRefType::Tag
        } else if full_name.starts_with("refs/remotes/") {
            RemoteGitRefType::RemoteBranch
        } else if current_head_ref.as_deref() == Some(short_name) {
            RemoteGitRefType::Head
        } else {
            RemoteGitRefType::LocalBranch
        };

        result
            .entry(hash.to_string())
            .or_default()
            .push(RemoteGitRef {
                name: full_name.to_string(),
                short_name: short_name.to_string(),
                ref_type,
            });
    }

    for refs in result.values_mut() {
        refs.sort_by_key(|r| r.ref_type);
    }

    result
}

fn format_git_date(raw: &str) -> String {
    let Some((date_part, time_part)) = raw.split_once(' ') else {
        return raw.to_owned();
    };
    let mut parts = date_part.split('-');
    let (Some(year), Some(month_str), Some(day_str), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return raw.to_owned();
    };
    let Ok(month_idx) = month_str.parse::<usize>() else {
        return raw.to_owned();
    };
    let Some(&month_name) = month_idx.checked_sub(1).and_then(|i| MONTH_NAMES.get(i)) else {
        return raw.to_owned();
    };
    let Ok(day) = day_str.parse::<u8>() else {
        return raw.to_owned();
    };
    if !(1..=31).contains(&day) || year.len() != 4 || !year.bytes().all(|b| b.is_ascii_digit()) {
        return raw.to_owned();
    }
    format!("{day} {month_name} {year}, {time_part}")
}

fn parse_log_bytes(
    data: &[u8],
    refs_by_hash: &HashMap<String, Vec<RemoteGitRef>>,
) -> Vec<RemoteGitCommit> {
    let mut commits = Vec::new();
    for record in data.split(|&b| b == 0x1e) {
        if record.is_empty() {
            continue;
        }
        if let Some(commit) = parse_commit_record(record, refs_by_hash) {
            commits.push(commit);
        }
    }
    commits
}

fn parse_commit_record(
    record: &[u8],
    refs_by_hash: &HashMap<String, Vec<RemoteGitRef>>,
) -> Option<RemoteGitCommit> {
    let mut parts = record.split(|&b| b == 0x1f);
    let hash_bytes = parts.next()?;
    let short_hash_bytes = parts.next()?;
    let parents_bytes = parts.next()?;
    let author_name_bytes = parts.next()?;
    let author_email_bytes = parts.next()?;
    let timestamp_bytes = parts.next()?;
    let formatted_date_bytes = parts.next()?;
    let summary_bytes = parts.next()?;
    let body_bytes = parts.next();
    let shortstat_bytes = parts.next();

    let hash_cow = String::from_utf8_lossy(hash_bytes);
    let hash = hash_cow.trim().to_owned();
    if hash.is_empty() {
        return None;
    }

    let short_hash_cow = String::from_utf8_lossy(short_hash_bytes);
    let short_hash_raw = short_hash_cow.trim();
    let short_hash = if short_hash_raw.is_empty() {
        hash.chars().take(7).collect()
    } else {
        short_hash_raw.to_owned()
    };

    let parent_hashes: Vec<String> = String::from_utf8_lossy(parents_bytes)
        .split_whitespace()
        .map(ToOwned::to_owned)
        .collect();

    let author_name = String::from_utf8_lossy(author_name_bytes).into_owned();
    let author_email = String::from_utf8_lossy(author_email_bytes).into_owned();
    let timestamp = String::from_utf8_lossy(timestamp_bytes)
        .trim()
        .parse::<i64>()
        .unwrap_or(0);
    let formatted_date = format_git_date(String::from_utf8_lossy(formatted_date_bytes).trim());

    let summary_cow = String::from_utf8_lossy(summary_bytes);
    let summary_raw = summary_cow.trim_end_matches(['\r', '\n']);
    let summary = if summary_raw.is_empty() {
        "(no commit message)".to_string()
    } else {
        summary_raw.to_owned()
    };

    let body = body_bytes.map_or_else(String::new, |bytes| {
        let cow = String::from_utf8_lossy(bytes);
        let trimmed = cow.trim_matches(['\r', '\n']);
        if trimmed.is_empty() {
            String::new()
        } else {
            trimmed.to_owned()
        }
    });

    let (files_changed, additions, deletions) = shortstat_bytes.map_or((0, 0, 0), |bytes| {
        parse_shortstat(&String::from_utf8_lossy(bytes))
    });

    let refs = refs_by_hash.get(hash.as_str()).cloned().unwrap_or_default();

    Some(RemoteGitCommit {
        hash,
        short_hash,
        parent_hashes,
        author_name,
        author_email,
        timestamp,
        formatted_date,
        summary,
        body,
        refs,
        files_changed,
        additions,
        deletions,
    })
}

fn parse_shortstat(text: &str) -> (usize, usize, usize) {
    let mut files = 0usize;
    let mut adds = 0usize;
    let mut dels = 0usize;

    for part in text.split(',') {
        let trimmed = part.trim();
        if trimmed.contains("file") {
            if let Some(num) = trimmed
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
            {
                files = num;
            }
        } else if trimmed.contains("insertion") {
            if let Some(num) = trimmed
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
            {
                adds = num;
            }
        } else if trimmed.contains("deletion")
            && let Some(num) = trimmed
                .split_whitespace()
                .next()
                .and_then(|s| s.parse().ok())
        {
            dels = num;
        }
    }

    (files, adds, dels)
}

fn parse_commit_files_numstat(text: &str) -> Vec<RemoteCommitFileChange> {
    let mut results = Vec::new();
    for line in text.lines() {
        let mut parts = line.splitn(3, '\t');
        let Some(adds_str) = parts.next() else {
            continue;
        };
        let Some(dels_str) = parts.next() else {
            continue;
        };
        let Some(file_path) = parts.next() else {
            continue;
        };
        let is_binary = adds_str == "-" && dels_str == "-";
        let additions = adds_str.trim().parse::<usize>().unwrap_or(0);
        let deletions = dels_str.trim().parse::<usize>().unwrap_or(0);
        results.push(RemoteCommitFileChange {
            path: file_path.to_string(),
            additions,
            deletions,
            is_binary,
        });
    }
    results
}

// ---------------------------------------------------------------------------
// Turn Diff & Checkpoint helpers (matches local GitTurnDiffBackend semantics)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PreTurnGitSnapshot {
    #[serde(default)]
    base_commit_hash: Option<String>,
    #[serde(default)]
    base_index_hash: Option<String>,
    #[serde(default)]
    untracked_files: BTreeSet<String>,
    #[serde(default)]
    untracked_mod_times_ms: BTreeMap<String, u128>,
    #[serde(default)]
    untracked_blob_hashes: BTreeMap<String, String>,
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
            Err(_) => Self::Base64(encode_base64(bytes)),
        }
    }

    fn to_bytes(&self) -> Vec<u8> {
        match self {
            Self::Text(text) => text.as_bytes().to_vec(),
            Self::Base64(b64) => decode_base64(b64).unwrap_or_default(),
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
    saved_created_files: BTreeMap<String, SavedFileContent>,
    #[serde(default)]
    pre_turn_untracked_blobs: BTreeMap<String, String>,
    #[serde(default)]
    created_files: Vec<String>,
    #[serde(default)]
    modified_files: Vec<String>,
    #[serde(default)]
    deleted_files: Vec<String>,
}

impl GitTurnState {
    fn from_value(v: &serde_json::Value) -> Self {
        serde_json::from_value::<Self>(v.clone()).unwrap_or_default()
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

fn batch_hash_object(working_dir: &Path, paths: &[&str], write: bool) -> HashMap<String, String> {
    let mut out_map = HashMap::new();
    if paths.is_empty() {
        return out_map;
    }

    let mut unique = Vec::with_capacity(paths.len());
    let mut seen = HashSet::with_capacity(paths.len());
    for &p in paths {
        if seen.insert(p) {
            unique.push(p);
        }
    }

    for chunk in unique.chunks(HASH_OBJECT_CHUNK) {
        let mut args = Vec::with_capacity(chunk.len() + 3);
        args.push("hash-object");
        if write {
            args.push("-w");
        }
        args.push("--");
        args.extend_from_slice(chunk);

        if let Some(out) = run_git_string(working_dir, &args) {
            let shas: Vec<&str> = out
                .lines()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            if shas.len() == chunk.len() {
                for (&path, sha) in chunk.iter().zip(shas) {
                    out_map.insert(path.to_string(), sha.to_string());
                }
                continue;
            }
        }

        for &path in chunk {
            let single_args: &[&str] = if write {
                &["hash-object", "-w", "--", path]
            } else {
                &["hash-object", "--", path]
            };
            if let Some(sha) = run_git_string(working_dir, single_args)
                && !sha.is_empty()
            {
                out_map.insert(path.to_string(), sha);
            }
        }
    }

    out_map
}

fn dedup_non_empty<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for item in items {
        if !item.is_empty() && seen.insert(item) {
            unique.push(item);
        }
    }
    unique
}

fn split_stdin_chunks<'a>(lines: &'a [&'a str]) -> Vec<&'a [&'a str]> {
    let mut chunks = Vec::new();
    let mut start = 0usize;
    while start < lines.len() {
        let mut end = start;
        let mut bytes = 0usize;
        while end < lines.len() {
            let line_bytes = lines[end].len() + 1;
            if end > start && bytes + line_bytes > CAT_FILE_STDIN_BUDGET {
                break;
            }
            bytes += line_bytes;
            end += 1;
        }
        chunks.push(&lines[start..end]);
        start = end;
    }
    chunks
}

fn run_git_with_stdin_lines(working_dir: &Path, args: &[&str], lines: &[&str]) -> Option<Vec<u8>> {
    let mut payload = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    for line in lines {
        payload.push_str(line);
        payload.push('\n');
    }

    let mut child = Command::new("git")
        .arg("-C")
        .arg(working_dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    let write_ok = if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(payload.as_bytes()).is_ok()
    } else {
        false
    };

    let output = child.wait_with_output().ok()?;
    (write_ok && output.status.success()).then_some(output.stdout)
}

fn batch_cat_file_blobs<'a>(
    working_dir: &Path,
    shas: impl IntoIterator<Item = &'a str>,
) -> HashMap<String, Vec<u8>> {
    let mut out_map = HashMap::new();
    let unique = dedup_non_empty(shas);
    if unique.is_empty() {
        return out_map;
    }

    for chunk in split_stdin_chunks(&unique) {
        let Some(out) = run_git_with_stdin_lines(working_dir, &["cat-file", "--batch"], chunk)
        else {
            continue;
        };

        let mut pos = 0usize;
        while pos < out.len() {
            let Some(nl_rel) = out[pos..].iter().position(|&b| b == b'\n') else {
                break;
            };
            let header = std::str::from_utf8(&out[pos..pos + nl_rel])
                .unwrap_or("")
                .trim_end_matches('\r');
            pos += nl_rel + 1;

            if header.is_empty() || header.ends_with(" missing") {
                continue;
            }
            let mut parts = header.split_ascii_whitespace();
            let (Some(oid), Some(kind), Some(size_str)) =
                (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let Ok(size) = size_str.parse::<usize>() else {
                break;
            };
            if pos + size > out.len() {
                break;
            }
            if kind == "blob" {
                out_map.insert(oid.to_string(), out[pos..pos + size].to_vec());
            }
            pos += size;
            if out.get(pos) == Some(&b'\n') {
                pos += 1;
            }
        }
    }

    out_map
}

fn batch_check_objects_exist<'a>(
    working_dir: &Path,
    shas: impl IntoIterator<Item = &'a str>,
) -> bool {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for sha in shas {
        if sha.is_empty() || sha.bytes().any(|b| b.is_ascii_whitespace()) {
            return false;
        }
        if seen.insert(sha) {
            unique.push(sha);
        }
    }
    if unique.is_empty() {
        return true;
    }

    for chunk in split_stdin_chunks(&unique) {
        let Some(stdout_bytes) =
            run_git_with_stdin_lines(working_dir, &["cat-file", "--batch-check"], chunk)
        else {
            return false;
        };

        let stdout = String::from_utf8_lossy(&stdout_bytes);
        let mut valid_count = 0usize;
        for line in stdout.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let mut parts = trimmed.split_ascii_whitespace();
            let (Some(_oid), Some(_kind), Some(size_str), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            else {
                return false;
            };
            if size_str.parse::<u64>().is_err() {
                return false;
            }
            valid_count += 1;
        }
        if valid_count != chunk.len() {
            return false;
        }
    }

    true
}

fn batch_ls_tree_paths(working_dir: &Path, tree_ref: &str, paths: &[&str]) -> HashSet<String> {
    let mut found = HashSet::new();
    for chunk in paths.chunks(HASH_OBJECT_CHUNK) {
        let mut args = Vec::with_capacity(chunk.len() + 5);
        args.extend(["ls-tree", "-z", "--name-only", tree_ref, "--"]);
        args.extend_from_slice(chunk);
        if let Some(bytes) = run_git_bytes(working_dir, &args, &[0]) {
            for raw in bytes.split(|&b| b == 0) {
                if !raw.is_empty() {
                    let p = String::from_utf8_lossy(raw);
                    if !p.is_empty() {
                        found.insert(p.into_owned());
                    }
                }
            }
        }
    }
    found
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
            "--no-optional-locks",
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
            "--no-optional-locks",
            "status",
            "--porcelain=v2",
            "-z",
            "--branch",
            "--untracked-files=all",
        ],
        &[0],
    )?;

    let (head_oid, has_tracked_dirty, untracked_list) = parse_porcelain_v2_status(&status_bytes);
    let mut untracked_files = BTreeSet::new();
    let mut mod_times = BTreeMap::new();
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

    let blob_hashes = if untracked_list.is_empty() {
        BTreeMap::new()
    } else {
        let path_refs: Vec<&str> = untracked_list.iter().map(String::as_str).collect();
        batch_hash_object(working_dir, &path_refs, true)
            .into_iter()
            .collect()
    };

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

fn parse_numstat_z(bytes: &[u8]) -> BTreeMap<String, (usize, usize)> {
    let mut map = BTreeMap::new();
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

struct GitPatchPrinter<'a>(&'a imara_diff::Interner<&'a str>);

impl imara_diff::UnifiedDiffPrinter for GitPatchPrinter<'_> {
    fn display_header(
        &self,
        mut f: impl std::fmt::Write,
        start_before: u32,
        start_after: u32,
        len_before: u32,
        len_after: u32,
    ) -> std::fmt::Result {
        let old_start = if len_before == 0 {
            start_before
        } else {
            start_before + 1
        };
        let new_start = if len_after == 0 {
            start_after
        } else {
            start_after + 1
        };
        writeln!(
            f,
            "@@ -{old_start},{len_before} +{new_start},{len_after} @@"
        )
    }

    fn display_context_token(
        &self,
        mut f: impl std::fmt::Write,
        token: imara_diff::Token,
    ) -> std::fmt::Result {
        let line = self.0[token];
        write!(f, " {line}")?;
        if !line.ends_with('\n') {
            writeln!(f, "\n\\ No newline at end of file")?;
        }
        Ok(())
    }

    fn display_hunk(
        &self,
        mut f: impl std::fmt::Write,
        before: &[imara_diff::Token],
        after: &[imara_diff::Token],
    ) -> std::fmt::Result {
        if let Some(&last) = before.last() {
            for &token in before {
                write!(f, "-{}", self.0[token])?;
            }
            if !self.0[last].ends_with('\n') {
                writeln!(f, "\n\\ No newline at end of file")?;
            }
        }
        if let Some(&last) = after.last() {
            for &token in after {
                write!(f, "+{}", self.0[token])?;
            }
            if !self.0[last].ends_with('\n') {
                writeln!(f, "\n\\ No newline at end of file")?;
            }
        }
        Ok(())
    }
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
            let input = imara_diff::InternedInput::new(old_str, new_str);
            let mut diff = imara_diff::Diff::compute(imara_diff::Algorithm::Histogram, &input);
            diff.postprocess_lines(&input);
            let adds = diff.count_additions() as usize;
            let dels = diff.count_removals() as usize;
            if adds == 0 && dels == 0 {
                return (0, 0, String::new());
            }
            let mut patch = format!(
                "diff --git a/{file_path} b/{file_path}\n--- a/{file_path}\n+++ b/{file_path}\n",
            );
            let printer = GitPatchPrinter(&input.interner);
            let _ = std::fmt::Write::write_fmt(
                &mut patch,
                format_args!(
                    "{}",
                    diff.unified_diff(&printer, imara_diff::UnifiedDiffConfig::default(), &input)
                ),
            );
            (adds, dels, patch)
        }
        (None, None) => (0, 0, String::new()),
    }
}

fn is_mtime_unchanged(working_dir: &Path, snapshot: &PreTurnGitSnapshot, path: &str) -> bool {
    let current_ms = file_mtime_ms(&working_dir.join(path)).unwrap_or(0);
    let old_ms = snapshot
        .untracked_mod_times_ms
        .get(path)
        .copied()
        .unwrap_or(0);
    current_ms <= old_ms.saturating_add(500)
}

fn compute_turn_summary(
    working_dir: &Path,
    snapshot: &PreTurnGitSnapshot,
) -> Option<RemoteTurnDiffSummary> {
    if !snapshot.is_git_repository {
        return None;
    }
    let repo_root = resolve_git_root(working_dir)?;
    let working_dir = repo_root.as_path();

    let raw_diff_info = snapshot.base_commit_hash.as_deref().and_then(|base_ref| {
        let raw_bytes = run_git_bytes(
            working_dir,
            &["diff", "--raw", "-z", "--no-renames", base_ref],
            &[0],
        )?;
        let raw_entries = parse_raw_diff_z(&raw_bytes);
        let numstat = run_git_bytes(
            working_dir,
            &["diff", "--numstat", "-z", "--no-renames", base_ref],
            &[0],
        )
        .map_or_default(|b| parse_numstat_z(&b));
        Some((raw_entries, numstat))
    });
    let current_untracked = list_untracked_files(working_dir);

    let mut modified_pre_untracked: HashSet<&str> = HashSet::new();
    let mut paths_to_hash: Vec<&str> = Vec::new();
    let mut checked_candidates: HashSet<&str> = HashSet::new();
    let mut check_candidate = |path: &str| {
        let Some(snapshot_path) = snapshot.untracked_files.get(path).map(String::as_str) else {
            return;
        };
        if !checked_candidates.insert(snapshot_path) {
            return;
        }
        if !is_mtime_unchanged(working_dir, snapshot, snapshot_path) {
            modified_pre_untracked.insert(snapshot_path);
        } else if snapshot.untracked_blob_hashes.contains_key(snapshot_path) {
            paths_to_hash.push(snapshot_path);
        }
    };

    if let Some((raw_entries, _)) = &raw_diff_info {
        for (status_char, path) in raw_entries {
            if *status_char == 'A' {
                check_candidate(path);
            }
        }
    }
    if let Some(untracked) = &current_untracked {
        for path in untracked {
            check_candidate(path);
        }
    }

    let current_hashes = batch_hash_object(working_dir, &paths_to_hash, false);
    for path in paths_to_hash {
        if let Some(old_sha) = snapshot.untracked_blob_hashes.get(path)
            && let Some(new_sha) = current_hashes.get(path)
            && new_sha != old_sha
        {
            modified_pre_untracked.insert(path);
        }
    }

    let mut shas_to_fetch: Vec<&str> = modified_pre_untracked
        .iter()
        .filter_map(|path| {
            snapshot
                .untracked_blob_hashes
                .get(*path)
                .map(String::as_str)
        })
        .collect();
    let current_set: HashSet<&str> = current_untracked
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(String::as_str)
        .collect();
    if current_untracked.is_some() {
        for old_path in &snapshot.untracked_files {
            if !current_set.contains(old_path.as_str())
                && !working_dir.join(old_path).exists()
                && let Some(old_sha) = snapshot.untracked_blob_hashes.get(old_path)
            {
                shas_to_fetch.push(old_sha.as_str());
            }
        }
    }
    let old_blobs = batch_cat_file_blobs(working_dir, shas_to_fetch);

    let mut items: Vec<RemoteTurnDiffFile> = Vec::new();
    let mut created_files: Vec<String> = Vec::new();
    let mut modified_files: Vec<String> = Vec::new();
    let mut deleted_files: Vec<String> = Vec::new();
    let mut pre_turn_untracked_blobs: BTreeMap<String, String> = BTreeMap::new();
    let mut cached_patches: BTreeMap<String, String> = BTreeMap::new();
    let mut tracked_diff_paths: Vec<String> = Vec::new();

    if let Some((raw_entries, numstat)) = raw_diff_info {
        for (status_char, path) in raw_entries {
            if status_char == 'A' && snapshot.untracked_files.contains(&path) {
                if modified_pre_untracked.contains(path.as_str()) {
                    let full_path = working_dir.join(&path);
                    if let Some(old_sha) = snapshot.untracked_blob_hashes.get(&path)
                        && let Some(old_bytes) = old_blobs.get(old_sha)
                        && let Ok(new_bytes) = std::fs::read(&full_path)
                    {
                        if old_bytes.as_slice() != new_bytes.as_slice() {
                            modified_files.push(path.clone());
                            pre_turn_untracked_blobs.insert(path.clone(), old_sha.clone());
                            let (adds, dels, patch) =
                                build_text_file_patch(&path, Some(old_bytes), Some(&new_bytes));
                            if !patch.is_empty() {
                                cached_patches.insert(path.clone(), patch);
                            }
                            items.push(RemoteTurnDiffFile {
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
                        items.push(RemoteTurnDiffFile {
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
            items.push(RemoteTurnDiffFile {
                path: path.clone(),
                additions: adds,
                deletions: dels,
            });
            tracked_diff_paths.push(path);
        }
    }

    if let Some(current_untracked) = &current_untracked {
        for path in current_untracked {
            let full_path = working_dir.join(path);
            if !snapshot.untracked_files.contains(path) {
                created_files.push(path.clone());
                let new_bytes = std::fs::read(&full_path).unwrap_or_default();
                let (adds, dels, patch) = build_text_file_patch(path, None, Some(&new_bytes));
                if !patch.is_empty() {
                    cached_patches.insert(path.clone(), patch);
                }
                items.push(RemoteTurnDiffFile {
                    path: path.clone(),
                    additions: adds,
                    deletions: dels,
                });
            } else if let Some(old_sha) = snapshot.untracked_blob_hashes.get(path)
                && modified_pre_untracked.contains(path.as_str())
                && let Some(old_bytes) = old_blobs.get(old_sha)
                && let Ok(new_bytes) = std::fs::read(&full_path)
                && old_bytes.as_slice() != new_bytes.as_slice()
            {
                modified_files.push(path.clone());
                pre_turn_untracked_blobs.insert(path.clone(), old_sha.clone());
                let (adds, dels, patch) =
                    build_text_file_patch(path, Some(old_bytes), Some(&new_bytes));
                if !patch.is_empty() {
                    cached_patches.insert(path.clone(), patch);
                }
                items.push(RemoteTurnDiffFile {
                    path: path.clone(),
                    additions: adds,
                    deletions: dels,
                });
            }
        }

        let tracked_seen: HashSet<String> = items.iter().map(|i| i.path.clone()).collect();
        for old_path in &snapshot.untracked_files {
            if current_set.contains(old_path.as_str()) || tracked_seen.contains(old_path) {
                continue;
            }
            if working_dir.join(old_path).exists() {
                continue;
            }
            deleted_files.push(old_path.clone());
            let mut dels = 0usize;
            if let Some(old_sha) = snapshot.untracked_blob_hashes.get(old_path) {
                pre_turn_untracked_blobs.insert(old_path.clone(), old_sha.clone());
                if let Some(old_bytes) = old_blobs.get(old_sha) {
                    let (_, d, patch) = build_text_file_patch(old_path, Some(old_bytes), None);
                    dels = d;
                    if !patch.is_empty() {
                        cached_patches.insert(old_path.clone(), patch);
                    }
                }
            }
            items.push(RemoteTurnDiffFile {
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
        for chunk in tracked_diff_paths.chunks(HASH_OBJECT_CHUNK) {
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
        saved_created_files: BTreeMap::new(),
        pre_turn_untracked_blobs,
        created_files,
        modified_files,
        deleted_files,
    };

    Some(RemoteTurnDiffSummary {
        files: items,
        raw_diff,
        can_revert: state.has_revert_data(),
        backend_state: serde_json::to_value(&state).ok(),
    })
}

fn normalize_rel_path(raw: &str, working_dir: &Path) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let p = Path::new(trimmed);
    if (p.is_absolute() || p.has_root())
        && let Ok(rel) = p.strip_prefix(working_dir)
    {
        let s = rel.to_string_lossy();
        return if s.contains('\\') {
            s.replace('\\', "/")
        } else {
            s.into_owned()
        };
    }
    if let Ok(canon_root) = working_dir.canonicalize()
        && p.is_absolute()
        && let Ok(canon_p) = p.canonicalize()
        && let Ok(rel) = canon_p.strip_prefix(&canon_root)
    {
        let s = rel.to_string_lossy();
        return if s.contains('\\') {
            s.replace('\\', "/")
        } else {
            s.into_owned()
        };
    }
    trimmed.to_string()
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
    for chunk in paths.chunks(HASH_OBJECT_CHUNK) {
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
    for chunk in paths.chunks(HASH_OBJECT_CHUNK) {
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
    root: &Path,
    backend_state: &serde_json::Value,
    is_reverted: bool,
    files: &[String],
    fallback_diffs: &[RemoteTurnFallbackDiff],
) -> RemoteTurnRevertOutcome {
    if is_reverted || !root.exists() {
        return RemoteTurnRevertOutcome {
            ok: false,
            is_reverted,
            backend_state: Some(backend_state.clone()),
        };
    }

    let mut state = GitTurnState::from_value(backend_state);
    if state.base_commit_hash.is_none() && !fallback_diffs.is_empty() {
        let mut ok = true;
        for diff in fallback_diffs.iter().rev() {
            let rel = normalize_rel_path(&diff.path, root);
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
        return RemoteTurnRevertOutcome {
            ok,
            is_reverted: ok,
            backend_state: serde_json::to_value(&state).ok(),
        };
    }

    let Some(resolved_root) = resolve_git_root(root) else {
        return RemoteTurnRevertOutcome {
            ok: false,
            is_reverted,
            backend_state: Some(backend_state.clone()),
        };
    };
    let base_ref = state
        .base_commit_hash
        .clone()
        .unwrap_or_else(|| "HEAD".to_string());

    let mut to_delete: BTreeSet<String> = state.created_files.iter().cloned().collect();
    let mut to_restore: BTreeSet<String> = state
        .modified_files
        .iter()
        .chain(state.deleted_files.iter())
        .cloned()
        .collect();

    if to_delete.is_empty() && to_restore.is_empty() && !files.is_empty() {
        let summary_paths: Vec<&str> = files.iter().map(String::as_str).collect();
        let in_base_tree = batch_ls_tree_paths(&resolved_root, &base_ref, &summary_paths);
        for path in files {
            if in_base_tree.contains(path) {
                to_restore.insert(path.clone());
            } else {
                to_delete.insert(path.clone());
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
            return RemoteTurnRevertOutcome {
                ok: false,
                is_reverted,
                backend_state: Some(backend_state.clone()),
            };
        }
    }

    let required_blobs: Vec<&str> = to_restore
        .iter()
        .filter_map(|rel| state.pre_turn_untracked_blobs.get(rel).map(String::as_str))
        .collect();
    if !batch_check_objects_exist(&resolved_root, required_blobs) {
        return RemoteTurnRevertOutcome {
            ok: false,
            is_reverted,
            backend_state: Some(backend_state.clone()),
        };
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

    let blob_entries: Vec<(String, String)> = state
        .pre_turn_untracked_blobs
        .iter()
        .filter(|(rel, _)| to_restore.remove(*rel))
        .map(|(rel, sha)| (rel.clone(), sha.clone()))
        .collect();
    let restored_blobs = batch_cat_file_blobs(
        &resolved_root,
        blob_entries.iter().map(|(_, sha)| sha.as_str()),
    );

    for (rel, blob_sha) in blob_entries {
        let full = resolved_root.join(&rel);
        if full.exists()
            && let Ok(bytes) = std::fs::read(&full)
        {
            state
                .saved_created_files
                .insert(rel.clone(), SavedFileContent::from_bytes(&bytes));
        }
        if let Some(restored_bytes) = restored_blobs.get(&blob_sha) {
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

    RemoteTurnRevertOutcome {
        ok: all_ok,
        is_reverted: all_ok,
        backend_state: serde_json::to_value(&state).ok(),
    }
}

fn restore_turn_with_git(
    root: &Path,
    backend_state: &serde_json::Value,
    is_reverted: bool,
    raw_diff: Option<&str>,
    fallback_diffs: &[RemoteTurnFallbackDiff],
) -> RemoteTurnRevertOutcome {
    if !is_reverted || !root.exists() {
        return RemoteTurnRevertOutcome {
            ok: false,
            is_reverted,
            backend_state: Some(backend_state.clone()),
        };
    }

    let state = GitTurnState::from_value(backend_state);
    if state.base_commit_hash.is_none() && !fallback_diffs.is_empty() {
        let mut ok = true;
        for diff in fallback_diffs {
            let rel = normalize_rel_path(&diff.path, root);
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
        return RemoteTurnRevertOutcome {
            ok,
            is_reverted: !ok,
            backend_state: Some(backend_state.clone()),
        };
    }

    let Some(resolved_root) = resolve_git_root(root) else {
        return RemoteTurnRevertOutcome {
            ok: false,
            is_reverted,
            backend_state: Some(backend_state.clone()),
        };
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
            let Some(diff_str) = raw_diff else {
                return RemoteTurnRevertOutcome {
                    ok: false,
                    is_reverted,
                    backend_state: Some(backend_state.clone()),
                };
            };
            let Some(patch) = extract_diff_sections_for_paths(diff_str, &tracked_modified) else {
                return RemoteTurnRevertOutcome {
                    ok: false,
                    is_reverted,
                    backend_state: Some(backend_state.clone()),
                };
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
            return RemoteTurnRevertOutcome {
                ok: false,
                is_reverted,
                backend_state: Some(backend_state.clone()),
            };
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
        && let Some(diff_str) = raw_diff
        && !diff_str.is_empty()
    {
        did_restore = apply_diff_data(&resolved_root, diff_str);
    }

    let ok = did_restore && all_ok;
    RemoteTurnRevertOutcome {
        ok,
        is_reverted: if ok { false } else { is_reverted },
        backend_state: Some(backend_state.clone()),
    }
}

fn load_turn_patch(
    working_dir: &Path,
    backend_state: &serde_json::Value,
    files: &[String],
) -> Option<String> {
    let repo_root = resolve_git_root(working_dir)?;
    let state = GitTurnState::from_value(backend_state);
    let base_ref = state.base_commit_hash?;
    let mut combined = String::new();
    for chunk in files.chunks(HASH_OBJECT_CHUNK) {
        let mut args = vec!["diff", "-U3", "--no-renames", &base_ref, "--"];
        for f in chunk {
            args.push(f.as_str());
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

fn remove_untracked_files_not_in(
    preserved: &BTreeSet<String>,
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

    if !batch_check_objects_exist(
        &resolved_root,
        snapshot.untracked_blob_hashes.values().map(String::as_str),
    ) {
        return false;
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

    let restored_blobs = batch_cat_file_blobs(
        &resolved_root,
        snapshot.untracked_blob_hashes.values().map(String::as_str),
    );
    for (rel, blob_sha) in &snapshot.untracked_blob_hashes {
        let Some(restored_bytes) = restored_blobs.get(blob_sha) else {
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

// ---------------------------------------------------------------------------
// Minimal zero-dep RFC 4648 base64 encode/decode for SavedFileContent parity
// ---------------------------------------------------------------------------

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn encode_base64(input: &[u8]) -> String {
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = if chunk.len() > 1 {
            u32::from(chunk[1])
        } else {
            0
        };
        let b2 = if chunk.len() > 2 {
            u32::from(chunk[2])
        } else {
            0
        };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(char::from(B64_ALPHABET[((n >> 18) & 0x3f) as usize]));
        out.push(char::from(B64_ALPHABET[((n >> 12) & 0x3f) as usize]));
        out.push(if chunk.len() > 1 {
            char::from(B64_ALPHABET[((n >> 6) & 0x3f) as usize])
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            char::from(B64_ALPHABET[(n & 0x3f) as usize])
        } else {
            '='
        });
    }
    out
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean: Vec<u8> = input.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !clean.len().is_multiple_of(4) {
        return None;
    }
    let val = |b: u8| -> Option<u32> {
        match b {
            b'A'..=b'Z' => Some(u32::from(b - b'A')),
            b'a'..=b'z' => Some(u32::from(b - b'a' + 26)),
            b'0'..=b'9' => Some(u32::from(b - b'0' + 52)),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    };
    let mut out = Vec::with_capacity((clean.len() / 4) * 3);
    for &[b0, b1, b2, b3] in clean.as_chunks::<4>().0 {
        let v0 = val(b0)?;
        let v1 = val(b1)?;
        let pad2 = b2 == b'=';
        let pad3 = b3 == b'=';
        let v2 = if pad2 { 0 } else { val(b2)? };
        let v3 = if pad3 { 0 } else { val(b3)? };
        let n = (v0 << 18) | (v1 << 12) | (v2 << 6) | v3;
        out.push(((n >> 16) & 0xff) as u8);
        if !pad2 {
            out.push(((n >> 8) & 0xff) as u8);
        }
        if !pad3 {
            out.push((n & 0xff) as u8);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::build_text_file_patch;
    use std::fmt::Write as _;

    #[test]
    fn build_text_file_patch_splits_distant_edits_into_separate_hunks() {
        let mut old = String::new();
        let mut new = String::new();
        for i in 1..=60 {
            let _ = writeln!(old, "line {i}");
            if i == 10 {
                new.push_str("line 10 changed\n");
            } else if i == 50 {
                new.push_str("line 50 changed\n");
            } else {
                let _ = writeln!(new, "line {i}");
            }
        }
        let (adds, dels, patch) = build_text_file_patch(
            "src/app/projects_panel.rs",
            Some(old.as_bytes()),
            Some(new.as_bytes()),
        );
        assert_eq!((adds, dels), (2, 2));
        let hunk_headers: Vec<&str> = patch.lines().filter(|l| l.starts_with("@@ ")).collect();
        assert_eq!(
            hunk_headers,
            vec!["@@ -7,7 +7,7 @@", "@@ -47,7 +47,7 @@"],
            "remote patch must split distant edits into separate -U3 hunks:\n{patch}"
        );
        assert!(!patch.contains("line 30"));
    }
}
