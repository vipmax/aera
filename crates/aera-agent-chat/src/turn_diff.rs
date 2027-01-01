//! Optional turn-diff summary models and backend abstraction for [`crate::ChatView`].

use std::any::Any;
use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::model::ToolDiff;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditedFileItem {
    pub path: String,
    pub additions: usize,
    pub deletions: usize,
}

impl EditedFileItem {
    pub fn filename(&self) -> &str {
        Path::new(&self.path)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.path)
    }

    pub fn directory(&self) -> String {
        match Path::new(&self.path).parent().and_then(|p| p.to_str()) {
            Some(parent) if !parent.is_empty() && parent != "." => format!("{parent}/"),
            _ => String::new(),
        }
    }
}

/// Opaque pre-turn snapshot produced by a [`TurnDiffBackend`].
#[derive(Clone)]
pub struct TurnDiffSnapshot(Arc<dyn Any + Send + Sync>);

impl TurnDiffSnapshot {
    pub fn new<T: Any + Send + Sync>(value: T) -> Self {
        Self(Arc::new(value))
    }

    pub fn downcast_ref<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.0.downcast_ref::<T>()
    }
}

impl fmt::Debug for TurnDiffSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TurnDiffSnapshot").finish_non_exhaustive()
    }
}

/// Persistent workspace checkpoint attached to a user turn so the working tree can be restored to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnCheckpoint {
    pub snapshot: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo_restore_snapshot: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct EditedFilesSummary {
    pub files: Vec<EditedFileItem>,
    #[serde(default)]
    pub raw_diff: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_diffs: Vec<ToolDiff>,
    /// Content-addressed SHA-256 hash in `agent_session_tool_blobs` storing `fallback_diffs`
    /// when offloaded from persisted session JSON.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_diffs_blob: Option<String>,
    #[serde(default)]
    pub is_reverted: bool,
    #[serde(default)]
    pub checkpoint_reverted: bool,
    #[serde(default)]
    pub can_revert: bool,
    /// Optional backend-specific state (e.g. git base/post refs) persisted across sessions.
    #[serde(default)]
    pub backend_state: Option<serde_json::Value>,
}

impl EditedFilesSummary {
    pub fn total_additions(&self) -> usize {
        self.files.iter().map(|f| f.additions).sum()
    }

    pub fn total_deletions(&self) -> usize {
        self.files.iter().map(|f| f.deletions).sum()
    }

    pub fn display_title(&self) -> String {
        let count = self.files.len();
        if self.is_reverted || self.checkpoint_reverted {
            if count == 1 {
                "1 file (Reverted)".to_string()
            } else {
                format!("{count} files (Reverted)")
            }
        } else if count == 1 {
            "Edited 1 file".to_string()
        } else {
            format!("Edited {count} files")
        }
    }

    pub fn can_undo_or_redo(&self) -> bool {
        !self.checkpoint_reverted
            && (self.can_revert
                || !self.fallback_diffs.is_empty()
                || self.fallback_diffs_blob.is_some())
    }

    #[must_use]
    pub fn has_loaded_fallback_diffs(&self) -> bool {
        !self.fallback_diffs.is_empty()
    }

    pub fn evict_fallback_diffs(&mut self) {
        self.fallback_diffs.clear();
    }

    /// Serializes `fallback_diffs` losslessly into a content-addressed [`crate::model::PreparedToolBlob`]
    /// so non-git revert/restore and review remain exact while keeping session JSON compact.
    pub fn extract_fallback_diffs_blob(&mut self) -> Option<crate::model::PreparedToolBlob> {
        if self.fallback_diffs.is_empty() {
            return None;
        }
        let body = crate::model::OffloadedToolBodyRef {
            detail: "",
            diffs: &self.fallback_diffs,
        };
        let json = serde_json::to_string(&body).ok()?;
        let hash = crate::model::sha256_hex(json.as_bytes());
        self.fallback_diffs_blob = Some(hash.clone());
        Some(crate::model::PreparedToolBlob { hash, json })
    }

    /// Fallback summary built solely from ACP [`ToolDiff`] items (e.g. non-git directory).
    pub fn from_tool_diffs(diffs: &[ToolDiff], working_dir: Option<&Path>) -> Option<Self> {
        if diffs.is_empty() {
            return None;
        }
        let mut by_path: BTreeMap<String, (usize, usize)> = BTreeMap::new();
        for diff in diffs {
            let rel = normalize_rel_path(&diff.path, working_dir);
            if rel.is_empty() {
                continue;
            }
            let entry = by_path.entry(rel).or_insert((0, 0));
            entry.0 += diff.added_lines;
            entry.1 += diff.deleted_lines;
        }
        if by_path.is_empty() {
            return None;
        }
        let files = by_path
            .into_iter()
            .map(|(path, (additions, deletions))| EditedFileItem {
                path,
                additions,
                deletions,
            })
            .collect();
        Some(Self {
            files,
            fallback_diffs: diffs.to_vec(),
            can_revert: true,
            ..Self::default()
        })
    }
}

/// Optional host backend that tracks per-turn file edits and supports reverting/restoring them.
///
/// When not configured on [`crate::ChatView`] or [`crate::AgentSessionStore`], turn-diff
/// tracking is skipped completely and no `EditedFiles` summary cards are rendered.
pub trait TurnDiffBackend: Send + Sync {
    /// Whether `working_dir` must exist on the local filesystem (false for remote SSH backends).
    fn requires_local_working_dir(&self) -> bool {
        true
    }

    /// Captures workspace state right before a prompt is sent. Returning `None` skips
    /// backend diffing for that turn (e.g. directory is not tracked by VCS).
    fn capture_snapshot(&self, working_dir: &Path) -> Option<TurnDiffSnapshot>;

    /// Computes an isolated summary of changes made during the turn relative to `snapshot`.
    fn compute_summary(
        &self,
        working_dir: &Path,
        snapshot: &TurnDiffSnapshot,
    ) -> Option<EditedFilesSummary>;

    /// Reverts the turn's edits on disk and updates `summary.is_reverted` / `backend_state`.
    fn revert_turn(&self, working_dir: Option<&Path>, summary: &mut EditedFilesSummary) -> bool;

    /// Re-applies previously reverted turn edits on disk and updates `summary.is_reverted`.
    fn restore_turn(&self, working_dir: Option<&Path>, summary: &mut EditedFilesSummary) -> bool;

    /// Loads a unified diff patch for review when `summary.raw_diff` is not already populated.
    fn load_patch(&self, _working_dir: &Path, _summary: &EditedFilesSummary) -> Option<String> {
        None
    }

    /// Serializes a captured [`TurnDiffSnapshot`] into a persistent checkpoint payload.
    fn snapshot_to_checkpoint(&self, _snapshot: &TurnDiffSnapshot) -> Option<serde_json::Value> {
        None
    }

    /// Restores the entire working tree (tracked, staged, and untracked files) to `checkpoint`.
    fn restore_checkpoint(&self, _working_dir: &Path, _checkpoint: &serde_json::Value) -> bool {
        false
    }
}

pub fn normalize_rel_path(raw: &str, working_dir: Option<&Path>) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some(root) = working_dir {
        let p = Path::new(trimmed);
        if (p.is_absolute() || p.has_root())
            && let Ok(rel) = p.strip_prefix(root)
        {
            let s = rel.to_string_lossy();
            return if s.contains('\\') {
                s.replace('\\', "/")
            } else {
                s.into_owned()
            };
        }
        if let Ok(canon_root) = aera_ui::canonicalize_path(root)
            && p.is_absolute()
            && let Ok(canon_p) = aera_ui::canonicalize_path(p)
            && let Ok(rel) = canon_p.strip_prefix(&canon_root)
        {
            let s = rel.to_string_lossy();
            return if s.contains('\\') {
                s.replace('\\', "/")
            } else {
                s.into_owned()
            };
        }
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_file_item_extracts_filename_and_directory() {
        let nested = EditedFileItem {
            path: "src/app/editor.rs".to_string(),
            additions: 4,
            deletions: 1,
        };
        assert_eq!(nested.filename(), "editor.rs");
        assert_eq!(nested.directory(), "src/app/");

        let root = EditedFileItem {
            path: "Cargo.toml".to_string(),
            additions: 1,
            deletions: 0,
        };
        assert_eq!(root.filename(), "Cargo.toml");
        assert_eq!(root.directory(), "");
    }

    #[test]
    fn edited_files_summary_aggregates_and_formats_titles() {
        let diffs = vec![
            ToolDiff::new(
                "/repo/src/a.rs",
                Some("old\n".to_string()),
                "new1\nnew2\n".to_string(),
            ),
            ToolDiff::new("/repo/src/a.rs", Some("x\n".to_string()), "y\n".to_string()),
            ToolDiff::new("/repo/README.md", None, "hello\n".to_string()),
        ];
        let mut summary =
            EditedFilesSummary::from_tool_diffs(&diffs, Some(Path::new("/repo"))).expect("summary");
        assert_eq!(summary.files.len(), 2);
        assert_eq!(summary.files[0].path, "README.md");
        assert_eq!(summary.files[1].path, "src/a.rs");
        assert_eq!(summary.total_additions(), 4);
        assert_eq!(summary.total_deletions(), 2);
        assert_eq!(summary.display_title(), "Edited 2 files");
        assert!(summary.can_undo_or_redo());

        summary.is_reverted = true;
        assert_eq!(summary.display_title(), "2 files (Reverted)");
        summary.checkpoint_reverted = true;
        assert!(!summary.can_undo_or_redo());
    }

    #[test]
    fn turn_diff_snapshot_downcasts_by_type() {
        let snap = TurnDiffSnapshot::new(42u32);
        assert_eq!(snap.downcast_ref::<u32>(), Some(&42));
        assert_eq!(snap.downcast_ref::<String>(), None);
    }

    #[test]
    fn normalize_rel_path_strips_working_dir_and_handles_empty() {
        assert_eq!(normalize_rel_path("   ", Some(Path::new("/repo"))), "");
        assert_eq!(
            normalize_rel_path("/repo/src/lib.rs", Some(Path::new("/repo"))),
            "src/lib.rs"
        );
        assert_eq!(
            normalize_rel_path("relative/file.rs", Some(Path::new("/repo"))),
            "relative/file.rs"
        );
        #[cfg(windows)]
        assert_eq!(
            normalize_rel_path(r"C:\repo\src\lib.rs", Some(Path::new(r"C:\repo"))),
            "src/lib.rs"
        );
    }
}
