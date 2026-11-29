use super::diff::parse_diff_git_header;
use super::{Command, DiffLineKind, HashSet, Path, PathBuf, Stdio, Write};

/// Git-backed implementation of [`aera_agent_chat::TurnDiffBackend`].
#[derive(Debug, Clone, Copy, Default)]
pub struct GitTurnDiffBackend;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PreTurnGitSnapshot {
    #[serde(default)]
    pub(super) base_commit_hash: Option<String>,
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
pub(super) struct GitTurnState {
    #[serde(default)]
    pub(super) base_commit_hash: Option<String>,
    #[serde(default)]
    base_index_hash: Option<String>,
    #[serde(default)]
    pub(super) post_turn_commit_hash: Option<String>,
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
    pub(super) fn from_summary(summary: &aera_agent_chat::EditedFilesSummary) -> Self {
        summary
            .backend_state
            .as_ref()
            .and_then(|v| serde_json::from_value::<Self>(v.clone()).ok())
            .unwrap_or_default()
    }

    pub(super) fn save_into(&self, summary: &mut aera_agent_chat::EditedFilesSummary) {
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
