use std::collections::HashMap;

use super::diff::parse_diff_git_header;
use super::{HashSet, Path, PathBuf, Stdio, Write};

const HASH_OBJECT_CHUNK: usize = 200;
/// Cap each `git cat-file --batch*` stdin payload to 4 KiB (~95 SHA lines),
/// which fits inside even the minimum OS pipe buffer without needing a writer thread.
const CAT_FILE_STDIN_BUDGET: usize = 4096;

/// Git-backed implementation of [`aera_agent_chat::TurnDiffBackend`].
#[derive(Debug, Clone, Copy, Default)]
pub struct GitTurnDiffBackend;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct PreTurnGitSnapshot {
    #[serde(skip)]
    repo_root: Option<PathBuf>,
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
    let output = crate::git::git_command()
        .arg("-C")
        .arg(working_dir)
        .args([
            "-c",
            "user.name=Aera",
            "-c",
            "user.email=aera@local",
            "-c",
            "core.autocrlf=false",
        ])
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

/// Splits `lines` into chunks whose serialized stdin payload (`line + '\n'`)
/// stays within [`CAT_FILE_STDIN_BUDGET`] bytes (always taking at least one line).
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

    let mut child = crate::git::git_command()
        .arg("-C")
        .arg(working_dir)
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;

    // Write the entire small chunk in one call and close stdin immediately before
    // waiting on stdout so git receives EOF without needing a background thread.
    let write_ok = if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(payload.as_bytes()).is_ok()
    } else {
        false
    };

    let output = child.wait_with_output().ok()?;
    (write_ok && output.status.success()).then_some(output.stdout)
}

pub(super) fn batch_cat_file_blobs<'a>(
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

pub(super) fn batch_check_objects_exist<'a>(
    working_dir: &Path,
    shas: impl IntoIterator<Item = &'a str>,
) -> bool {
    let mut unique = Vec::new();
    let mut seen = HashSet::new();
    for sha in shas {
        // Reject empty or malformed SHAs instead of silently skipping them.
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
            // Existing objects format as "<oid> <type> <size>"; missing/ambiguous ones do not.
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

fn resolve_git_root(working_dir: &Path) -> Option<PathBuf> {
    if !working_dir.exists() {
        return None;
    }
    let top = run_git_string(working_dir, &["rev-parse", "--show-toplevel"])?;
    if top.is_empty() {
        return None;
    }
    let root = PathBuf::from(top);
    Some(aera_ui::canonicalize_path(&root).unwrap_or(root))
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

    let blob_hashes = if untracked_list.is_empty() {
        std::collections::BTreeMap::new()
    } else {
        let path_refs: Vec<&str> = untracked_list.iter().map(String::as_str).collect();
        batch_hash_object(working_dir, &path_refs, true)
            .into_iter()
            .collect()
    };

    Some(PreTurnGitSnapshot {
        repo_root: Some(repo_root),
        base_commit_hash,
        base_index_hash,
        untracked_files,
        untracked_mod_times_ms: mod_times,
        untracked_blob_hashes: blob_hashes,
        is_git_repository: true,
    })
}

pub(super) fn parse_raw_and_numstat_z(
    bytes: &[u8],
) -> (
    Vec<(char, String)>,
    std::collections::BTreeMap<String, (usize, usize)>,
) {
    if bytes.is_empty() {
        return (Vec::new(), std::collections::BTreeMap::new());
    }
    let tokens: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    let mut entries = Vec::new();
    let mut numstat = std::collections::BTreeMap::new();
    let mut in_numstat = false;
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok.is_empty() {
            i += 1;
            continue;
        }
        if !in_numstat && tok.starts_with(b":") {
            let meta = String::from_utf8_lossy(tok);
            i += 1;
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
            continue;
        }

        in_numstat = true;
        let rec = String::from_utf8_lossy(tok);
        i += 1;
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
                    numstat.insert(new_path, (adds, dels));
                }
            }
        } else {
            numstat.insert(path_part.to_string(), (adds, dels));
        }
    }
    (entries, numstat)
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
) -> Option<aera_agent_chat::EditedFilesSummary> {
    if !snapshot.is_git_repository {
        return None;
    }
    let owned_root;
    let working_dir = if let Some(root) = snapshot.repo_root.as_deref().filter(|p| p.exists()) {
        root
    } else {
        owned_root = resolve_git_root(working_dir)?;
        owned_root.as_path()
    };

    let raw_diff_info = snapshot.base_commit_hash.as_deref().and_then(|base_ref| {
        let combined_bytes = run_git_bytes(
            working_dir,
            &["diff", "--raw", "--numstat", "-z", "--no-renames", base_ref],
            &[0],
        )?;
        Some(parse_raw_and_numstat_z(&combined_bytes))
    });
    let current_untracked = list_untracked_files(working_dir);

    // Check each pre-turn untracked candidate once: if mtime changed, treat as modified;
    // otherwise batch-hash it to catch same-second edits.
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

    let mut items: Vec<aera_agent_chat::EditedFileItem> = Vec::new();
    let mut created_files: Vec<String> = Vec::new();
    let mut modified_files: Vec<String> = Vec::new();
    let mut deleted_files: Vec<String> = Vec::new();
    let mut pre_turn_untracked_blobs: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut cached_patches: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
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
                items.push(aera_agent_chat::EditedFileItem {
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
                items.push(aera_agent_chat::EditedFileItem {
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
        fallback_diffs_blob: None,
        is_reverted: false,
        checkpoint_reverted: false,
        can_revert: state.has_revert_data(),
        backend_state: serde_json::to_value(&state).ok(),
    })
}

fn remove_empty_parent_dirs(file_path: &Path, root: &Path) {
    let root_canon = aera_ui::canonicalize_path(root).unwrap_or_else(|_| root.to_path_buf());
    let mut cur = file_path.parent().map(Path::to_path_buf);
    while let Some(dir) = cur {
        let dir_canon = aera_ui::canonicalize_path(&dir).unwrap_or_else(|_| dir.clone());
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
    let Ok(mut child) = crate::git::git_command()
        .arg("-C")
        .arg(working_dir)
        .args([
            "-c",
            "core.autocrlf=false",
            "apply",
            "--whitespace=nowarn",
            "-",
        ])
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
        let summary_paths: Vec<&str> = summary.files.iter().map(|i| i.path.as_str()).collect();
        let in_base_tree = batch_ls_tree_paths(&resolved_root, &base_ref, &summary_paths);
        for item in &summary.files {
            if in_base_tree.contains(&item.path) {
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

    let required_blobs: Vec<&str> = to_restore
        .iter()
        .filter_map(|rel| state.pre_turn_untracked_blobs.get(rel).map(String::as_str))
        .collect();
    if !batch_check_objects_exist(&resolved_root, required_blobs) {
        return false;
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
        for chunk in summary.files.chunks(HASH_OBJECT_CHUNK) {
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
