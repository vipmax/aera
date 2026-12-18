use super::{GitBranchMetadata, GitWorktree, Path, PathBuf};

/// Loads current branch, local branches, and worktrees for `repo_root`.
pub fn load_branch_metadata(repo_root: &Path) -> GitBranchMetadata {
    let current_branch = crate::git::git_command()
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty() && s != "HEAD")
        .unwrap_or_else(|| {
            crate::git::git_command()
                .args(["rev-parse", "--short", "HEAD"])
                .current_dir(repo_root)
                .output()
                .ok()
                .filter(|o| o.status.success())
                .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "HEAD".to_string())
        });

    let local_branches = crate::git::git_command()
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

    let worktrees = crate::git::git_command()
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
        if let Some(raw_path) = cur_path.take()
            && !*is_bare
        {
            let is_main = out.is_empty();
            let canonical_path = aera_ui::canonicalize_path(&raw_path).ok();
            let path = canonical_path.clone().unwrap_or(raw_path);
            let branch = cur_branch.take().unwrap_or_else(|| "HEAD".to_string());
            out.push(GitWorktree {
                path,
                canonical_path,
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
    let home = aera_ui::home_dir().ok_or_else(|| "Home directory not set".to_string())?;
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
    let target_dir = home
        .join("aera")
        .join("worktrees")
        .join(repo_name)
        .join(sanitized_branch);

    if let Some(parent) = target_dir.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }

    let branch_exists = crate::git::git_command()
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(repo_root)
        .status()
        .is_ok_and(|s| s.success());

    let mut cmd = crate::git::git_command();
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

    let out = crate::git::git_command()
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
