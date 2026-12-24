//! Pure ACP v1 subagent tree state, work state snapshots, and persistence summaries.
//!
//! Kept decoupled from GPUI so every protocol invariant (patch semantics,
//! cycle/reparenting rejection, independent directory inheritance, replay vs
//! live capability rules, and pre-order tree traversal) is unit-tested directly.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v1::schema::{IdleStopReason, StateUpdate, SubagentUpdate};
use serde::{Deserialize, Serialize};

/// Foreground work state of an ACP child (subagent) session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubagentWorkState {
    /// Never reported, or explicitly cleared via `state: null`, or historical
    /// running state discarded across `session/load`/`session/resume`.
    #[default]
    Unconfirmed,
    Running,
    RequiresAction,
    Idle {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        stop_reason: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error_message: Option<String>,
    },
    /// Wire `unknown` state reported by the Agent when observability is lost.
    Unknown,
    /// Local display-only state applied when the ACP connection drops.
    Disconnected,
    /// Unrecognized protocol or extension (`_*`) state preserved losslessly.
    Other {
        state: String,
    },
}

impl SubagentWorkState {
    #[must_use]
    pub fn from_acp(state: &StateUpdate) -> Self {
        match state {
            StateUpdate::Running(_) => Self::Running,
            StateUpdate::RequiresAction(_) => Self::RequiresAction,
            StateUpdate::Unknown(_) => Self::Unknown,
            StateUpdate::Idle(idle) => {
                let (stop_reason, error_code, error_message) = match &idle.stop_reason {
                    Some(IdleStopReason::EndTurn) => (Some("end_turn".to_string()), None, None),
                    Some(IdleStopReason::MaxTokens) => (Some("max_tokens".to_string()), None, None),
                    Some(IdleStopReason::MaxTurnRequests) => {
                        (Some("max_turn_requests".to_string()), None, None)
                    }
                    Some(IdleStopReason::Refusal) => (Some("refusal".to_string()), None, None),
                    Some(IdleStopReason::Cancelled) => (Some("cancelled".to_string()), None, None),
                    Some(IdleStopReason::Error(err_stop)) => {
                        let (code, msg) = match &err_stop.error {
                            Some(err) => (
                                Some(i32::from(err.code)),
                                (!err.message.trim().is_empty()).then(|| err.message.clone()),
                            ),
                            None => (None, None),
                        };
                        (Some("error".to_string()), code, msg)
                    }
                    Some(IdleStopReason::Other(other)) => {
                        (Some(other.stop_reason.clone()), None, None)
                    }
                    None | Some(_) => (None, None, None),
                };
                Self::Idle {
                    stop_reason,
                    error_code,
                    error_message,
                }
            }
            StateUpdate::Other(other) => Self::Other {
                state: other.state.clone(),
            },
            _ => Self::Unconfirmed,
        }
    }

    #[must_use]
    pub const fn is_active(&self) -> bool {
        matches!(self, Self::Running | Self::RequiresAction)
    }

    #[must_use]
    pub const fn is_running(&self) -> bool {
        matches!(self, Self::Running)
    }

    #[must_use]
    pub const fn is_requires_action(&self) -> bool {
        matches!(self, Self::RequiresAction)
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        matches!(
            self,
            Self::Idle {
                stop_reason: Some(reason),
                ..
            } if reason == "cancelled"
        )
    }

    #[must_use]
    pub fn is_error(&self) -> bool {
        matches!(
            self,
            Self::Idle {
                stop_reason: Some(reason),
                ..
            } if reason == "error"
        )
    }

    #[must_use]
    pub fn error_message(&self) -> Option<&str> {
        match self {
            Self::Idle {
                stop_reason: Some(reason),
                error_message,
                ..
            } if reason == "error" => error_message.as_deref().or(Some("Subagent failed")),
            _ => None,
        }
    }

    #[must_use]
    pub fn short_label(&self) -> &'static str {
        match self {
            Self::Running => "Running",
            Self::RequiresAction => "Needs approval",
            Self::Idle {
                stop_reason: Some(reason),
                ..
            } if reason == "cancelled" => "Cancelled",
            Self::Idle {
                stop_reason: Some(reason),
                ..
            } if reason == "error" => "Error",
            Self::Idle { .. } => "Idle",
            Self::Unknown => "Unknown",
            Self::Disconnected => "Disconnected",
            Self::Unconfirmed => "Inactive",
            Self::Other { .. } => "Active",
        }
    }
}

/// Lightweight subagent tree node persisted alongside `SavedAgentSession`
/// so `ProjectsPanel` can render collapsed subagent trees without loading
/// full session JSON blobs.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SubagentSummary {
    pub session_id: String,
    pub parent_session_id: String,
    #[serde(default)]
    pub depth: usize,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub state: SubagentWorkState,
    #[serde(default)]
    pub can_cancel: bool,
    #[serde(default)]
    pub has_pending_approval: bool,
    #[serde(default)]
    pub tool_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_activity: Option<String>,
    #[serde(default)]
    pub order: usize,
}

/// Full in-memory record for an announced ACP subagent session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentRecord {
    pub session_id: String,
    pub parent_session_id: String,
    /// Parent's display label from `subagent_update.title`.
    pub title: Option<String>,
    /// Child's own title from `session_info_update` (fallback only; does not overwrite `title`).
    pub session_info_title: Option<String>,
    pub description: Option<String>,
    /// Last observed model display label from the child's `config_option_update` (read-only metadata).
    pub model_label: Option<String>,
    /// True only while `capabilities.cancel` is advertised on a live connection.
    pub can_cancel: bool,
    pub state: SubagentWorkState,
    /// Explicit `cwd` reported for this child (`None` = inherit from immediate parent).
    pub cwd: Option<PathBuf>,
    /// Explicit `additionalDirectories` reported for this child (`None` = inherit from immediate parent).
    pub additional_directories: Option<Vec<PathBuf>>,
    pub tool_count: usize,
    pub latest_activity: Option<String>,
    pub has_pending_approval: bool,
    pub order: usize,
}

impl SubagentRecord {
    #[must_use]
    pub fn display_title(&self) -> String {
        if let Some(t) = self
            .title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return t.to_string();
        }
        if let Some(t) = self
            .session_info_title
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return t.to_string();
        }
        if let Some(d) = self
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let first = d.lines().next().unwrap_or(d).trim();
            if !first.is_empty() {
                return first.to_string();
            }
        }
        format!("Subagent #{}", self.order.saturating_add(1))
    }
}

/// Outcome returned when applying a `subagent_update` to [`SubagentTree`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentUpdateOutcome {
    pub session_id: String,
    pub parent_session_id: String,
    pub is_new: bool,
    pub became_cancelled: bool,
}

/// Reason a `subagent_update` was rejected per ACP ownership invariants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentUpdateRejected {
    EmptySessionId,
    SelfParent,
    ReparentAttempt,
    CycleDetected,
}

/// Pure ownership tree for all announced subagent sessions under a root session.
#[derive(Debug, Clone, Default)]
pub struct SubagentTree {
    records: HashMap<String, SubagentRecord>,
    order: Vec<String>,
    children_by_parent: HashMap<String, Vec<String>>,
}

impl SubagentTree {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.records.len()
    }

    #[must_use]
    pub fn contains(&self, session_id: &str) -> bool {
        self.records.contains_key(session_id)
    }

    #[must_use]
    pub fn get(&self, session_id: &str) -> Option<&SubagentRecord> {
        self.records.get(session_id)
    }

    pub fn get_mut(&mut self, session_id: &str) -> Option<&mut SubagentRecord> {
        self.records.get_mut(session_id)
    }

    pub fn clear(&mut self) {
        self.records.clear();
        self.order.clear();
        self.children_by_parent.clear();
    }

    /// Inserts a restored record from local persistence (with `can_cancel = false`
    /// and non-active state).
    pub fn restore_record(&mut self, mut record: SubagentRecord) {
        if record.session_id.is_empty()
            || record.session_id == record.parent_session_id
            || self.records.contains_key(&record.session_id)
        {
            return;
        }
        record.can_cancel = false;
        record.has_pending_approval = false;
        if record.state.is_active() {
            record.state = SubagentWorkState::Unconfirmed;
        }
        let sid = record.session_id.clone();
        let parent_id = record.parent_session_id.clone();
        record.order = self.order.len();
        self.order.push(sid.clone());
        self.children_by_parent
            .entry(parent_id)
            .or_default()
            .push(sid.clone());
        self.records.insert(sid, record);
    }

    /// Applies an ACP `subagent_update` sent on `parent_session_id`.
    ///
    /// When `is_historical` is `true` (buffered before `session/load` completes),
    /// `capabilities` never become active and historical `running`/`requires_action`
    /// snapshots are normalized to `Unconfirmed`.
    pub fn apply_update(
        &mut self,
        parent_session_id: &str,
        update: &SubagentUpdate,
        is_historical: bool,
    ) -> Result<SubagentUpdateOutcome, SubagentUpdateRejected> {
        let child_id = update.session_id.0.as_ref();
        if child_id.is_empty() {
            return Err(SubagentUpdateRejected::EmptySessionId);
        }
        if child_id == parent_session_id {
            return Err(SubagentUpdateRejected::SelfParent);
        }

        let is_new = if let Some(existing) = self.records.get(child_id) {
            if existing.parent_session_id != parent_session_id {
                return Err(SubagentUpdateRejected::ReparentAttempt);
            }
            false
        } else {
            // Check for cycles: walk from parent_session_id upwards (step-bounded, zero alloc).
            let mut cursor = parent_session_id;
            let max_steps = self.records.len();
            let mut steps = 0usize;
            while let Some(rec) = self.records.get(cursor) {
                if rec.parent_session_id == child_id || steps >= max_steps {
                    return Err(SubagentUpdateRejected::CycleDetected);
                }
                steps += 1;
                cursor = rec.parent_session_id.as_str();
            }
            let order = self.order.len();
            let child_owned = child_id.to_string();
            let parent_owned = parent_session_id.to_string();
            self.order.push(child_owned.clone());
            self.children_by_parent
                .entry(parent_owned.clone())
                .or_default()
                .push(child_owned.clone());
            self.records.insert(
                child_owned.clone(),
                SubagentRecord {
                    session_id: child_owned,
                    parent_session_id: parent_owned,
                    title: None,
                    session_info_title: None,
                    description: None,
                    model_label: None,
                    can_cancel: false,
                    state: SubagentWorkState::Unconfirmed,
                    cwd: None,
                    additional_directories: None,
                    tool_count: 0,
                    latest_activity: None,
                    has_pending_approval: false,
                    order,
                },
            );
            true
        };

        let Some(rec) = self.records.get_mut(child_id) else {
            return Err(SubagentUpdateRejected::EmptySessionId);
        };

        match &update.title {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => rec.title = None,
            MaybeUndefined::Value(v) => rec.title = Some(v.clone()),
        }
        match &update.description {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => rec.description = None,
            MaybeUndefined::Value(v) => rec.description = Some(v.clone()),
        }
        match &update.cwd {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => rec.cwd = None,
            MaybeUndefined::Value(v) => rec.cwd = Some(v.clone()),
        }
        match &update.additional_directories {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => rec.additional_directories = None,
            MaybeUndefined::Value(v) => rec.additional_directories = Some(v.clone()),
        }

        if !is_historical {
            match &update.capabilities {
                MaybeUndefined::Undefined => {}
                MaybeUndefined::Null => rec.can_cancel = false,
                MaybeUndefined::Value(caps) => rec.can_cancel = caps.cancel.is_some(),
            }
        }

        let prev_cancelled = rec.state.is_cancelled();
        match &update.state {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => rec.state = SubagentWorkState::Unconfirmed,
            MaybeUndefined::Value(state) => {
                let parsed = SubagentWorkState::from_acp(state);
                if is_historical && parsed.is_active() {
                    rec.state = SubagentWorkState::Unconfirmed;
                } else {
                    rec.state = parsed;
                }
            }
        }
        let became_cancelled = !is_historical && !prev_cancelled && rec.state.is_cancelled();

        Ok(SubagentUpdateOutcome {
            session_id: child_id.to_string(),
            parent_session_id: parent_session_id.to_string(),
            is_new,
            became_cancelled,
        })
    }

    /// Discards live capabilities and unconfirmed running/action states when
    /// initiating `session/load` or `session/resume` on the root session.
    pub fn discard_live_state_for_reconnect(&mut self) {
        for rec in self.records.values_mut() {
            rec.can_cancel = false;
            rec.has_pending_approval = false;
            if rec.state.is_active() {
                rec.state = SubagentWorkState::Unconfirmed;
            }
        }
    }

    /// Transitions active children to local `Disconnected` state on connection loss,
    /// preserving recorded terminal outcomes (`Idle`) and clearing capabilities.
    pub fn mark_disconnected(&mut self) {
        for rec in self.records.values_mut() {
            rec.can_cancel = false;
            rec.has_pending_approval = false;
            if rec.state.is_active() {
                rec.state = SubagentWorkState::Disconnected;
            }
        }
    }

    /// Computes effective `cwd` for `session_id` by inheriting independently from
    /// immediate parents up to `root_cwd`.
    #[must_use]
    pub fn effective_cwd(&self, session_id: &str, root_cwd: Option<&Path>) -> Option<PathBuf> {
        let mut cursor = session_id;
        let max_steps = self.records.len();
        let mut steps = 0usize;
        while let Some(rec) = self.records.get(cursor) {
            if let Some(ref cwd) = rec.cwd {
                return Some(cwd.clone());
            }
            if steps >= max_steps {
                break;
            }
            steps += 1;
            cursor = rec.parent_session_id.as_str();
        }
        root_cwd.map(Path::to_path_buf)
    }

    /// Computes effective `additionalDirectories` for `session_id`, inheriting
    /// independently of `cwd`.
    #[must_use]
    pub fn effective_additional_dirs(
        &self,
        session_id: &str,
        root_dirs: &[PathBuf],
    ) -> Vec<PathBuf> {
        let mut cursor = session_id;
        let max_steps = self.records.len();
        let mut steps = 0usize;
        while let Some(rec) = self.records.get(cursor) {
            if let Some(ref dirs) = rec.additional_directories {
                return dirs.clone();
            }
            if steps >= max_steps {
                break;
            }
            steps += 1;
            cursor = rec.parent_session_id.as_str();
        }
        root_dirs.to_vec()
    }

    /// Returns direct children of `parent_session_id` in announcement order.
    #[must_use]
    pub fn direct_children(&self, parent_session_id: &str) -> Vec<&SubagentRecord> {
        self.children_by_parent
            .get(parent_session_id)
            .map_or_default(|ids| ids.iter().filter_map(|id| self.records.get(id)).collect())
    }

    /// Returns all transitive descendants of `ancestor_session_id`.
    #[must_use]
    pub fn descendant_ids(&self, ancestor_session_id: &str) -> Vec<String> {
        let Some(initial) = self.children_by_parent.get(ancestor_session_id) else {
            return Vec::new();
        };
        let mut out = Vec::with_capacity(initial.len());
        let mut stack: Vec<&str> = Vec::with_capacity(initial.len());
        let mut visited: HashSet<&str> = HashSet::with_capacity(initial.len());
        for cid in initial {
            if visited.insert(cid.as_str()) {
                out.push(cid.clone());
                stack.push(cid.as_str());
            }
        }
        while let Some(parent) = stack.pop() {
            if let Some(children) = self.children_by_parent.get(parent) {
                for cid in children {
                    if visited.insert(cid.as_str()) {
                        out.push(cid.clone());
                        stack.push(cid.as_str());
                    }
                }
            }
        }
        out
    }

    /// Returns `(subagent_id_or_none_for_root, display_label)` breadcrumbs from root
    /// down to (and including) `session_id`.
    #[must_use]
    pub fn breadcrumbs(
        &self,
        session_id: &str,
        root_session_id: &str,
        root_title: &str,
    ) -> Vec<(Option<String>, String)> {
        let mut chain: Vec<(Option<String>, String)> = Vec::new();
        let mut cursor = session_id;
        let max_steps = self.records.len();
        let mut steps = 0usize;
        while let Some(rec) = self.records.get(cursor) {
            if steps >= max_steps {
                break;
            }
            steps += 1;
            chain.push((Some(rec.session_id.clone()), rec.display_title()));
            if rec.parent_session_id == root_session_id {
                break;
            }
            cursor = rec.parent_session_id.as_str();
        }
        chain.push((None, root_title.to_string()));
        chain.reverse();
        chain
    }

    /// Returns a depth-first pre-order list of [`SubagentSummary`] items rooted
    /// under `root_session_id` (plus any orphaned nodes at depth 0 if root ID changed).
    #[must_use]
    pub fn preorder_summaries(
        &self,
        root_session_id: &str,
        root_cwd: Option<&Path>,
    ) -> Vec<SubagentSummary> {
        fn build_summary(
            rec: &SubagentRecord,
            depth: usize,
            effective_cwd: Option<&Path>,
            root_cwd: Option<&Path>,
        ) -> SubagentSummary {
            let explicit_diff_cwd = match (effective_cwd, root_cwd) {
                (Some(c), Some(r)) if c == r => None,
                (Some(c), _) => Some(c.to_string_lossy().to_string()),
                (None, _) => None,
            };
            SubagentSummary {
                session_id: rec.session_id.clone(),
                parent_session_id: rec.parent_session_id.clone(),
                depth,
                title: rec.display_title(),
                description: rec.description.clone(),
                model_label: rec.model_label.clone(),
                cwd: explicit_diff_cwd,
                state: rec.state.clone(),
                can_cancel: rec.can_cancel,
                has_pending_approval: rec.has_pending_approval,
                tool_count: rec.tool_count,
                latest_activity: rec.latest_activity.clone(),
                order: rec.order,
            }
        }

        fn visit<'a>(
            tree: &'a SubagentTree,
            parent_id: &str,
            depth: usize,
            parent_effective_cwd: Option<&Path>,
            root_cwd: Option<&Path>,
            visited: &mut HashSet<&'a str>,
            out: &mut Vec<SubagentSummary>,
        ) {
            let Some(children) = tree.children_by_parent.get(parent_id) else {
                return;
            };
            for cid in children {
                let Some(rec) = tree.records.get(cid) else {
                    continue;
                };
                if !visited.insert(rec.session_id.as_str()) {
                    continue;
                }
                let eff_cwd = rec.cwd.as_deref().or(parent_effective_cwd);
                out.push(build_summary(rec, depth, eff_cwd, root_cwd));
                visit(
                    tree,
                    &rec.session_id,
                    depth + 1,
                    eff_cwd,
                    root_cwd,
                    visited,
                    out,
                );
            }
        }

        if self.order.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(self.order.len());
        let mut visited: HashSet<&str> = HashSet::with_capacity(self.order.len());
        visit(
            self,
            root_session_id,
            0,
            root_cwd,
            root_cwd,
            &mut visited,
            &mut out,
        );

        // Include any records whose parent wasn't matched (e.g., before root session ID stabilized).
        if visited.len() < self.records.len() {
            for id in &self.order {
                if visited.contains(id.as_str()) {
                    continue;
                }
                if let Some(rec) = self.records.get(id)
                    && !self.records.contains_key(&rec.parent_session_id)
                {
                    visited.insert(rec.session_id.as_str());
                    let eff_cwd = rec.cwd.as_deref().or(root_cwd);
                    out.push(build_summary(rec, 0, eff_cwd, root_cwd));
                    visit(
                        self,
                        &rec.session_id,
                        1,
                        eff_cwd,
                        root_cwd,
                        &mut visited,
                        &mut out,
                    );
                }
            }
        }

        out
    }

    /// Returns whether any child in the tree currently has `Running` work.
    #[must_use]
    pub fn has_any_running(&self) -> bool {
        self.records.values().any(|r| r.state.is_running())
    }

    /// Returns whether any child in the tree currently needs user approval.
    #[must_use]
    pub fn has_any_needs_approval(&self) -> bool {
        self.records
            .values()
            .any(|r| r.has_pending_approval || r.state.is_requires_action())
    }

    /// Returns all currently active (`Running` or `RequiresAction`) subagents in order.
    #[must_use]
    pub fn active_records(&self) -> Vec<&SubagentRecord> {
        self.order
            .iter()
            .filter_map(|id| self.records.get(id))
            .filter(|rec| rec.state.is_active() || rec.has_pending_approval)
            .collect()
    }

    /// Iterates over all records in announcement order.
    pub fn iter(&self) -> impl Iterator<Item = &SubagentRecord> {
        self.order.iter().filter_map(|id| self.records.get(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agent_client_protocol::v1::schema::{
        ErrorStopReason, IdleStateUpdate, RunningStateUpdate, SessionCancelCapabilities,
        SubagentSessionCapabilities, UnknownStateUpdate,
    };

    #[test]
    fn subagent_patch_semantics_and_inheritance() {
        let mut tree = SubagentTree::new();
        let root_cwd = Path::new("/workspace/repo");
        let root_extra = vec![PathBuf::from("/workspace/shared")];

        let upd = SubagentUpdate::new("child_1")
            .title("Test investigator")
            .description("Investigates failures")
            .capabilities(
                SubagentSessionCapabilities::new().cancel(SessionCancelCapabilities::new()),
            )
            .state(StateUpdate::Running(RunningStateUpdate::new()))
            .cwd(PathBuf::from("/workspace/repo/.worktrees/wt1"))
            .additional_directories(vec![]);

        let out = tree.apply_update("root", &upd, false).expect("announced");
        assert!(out.is_new);
        assert!(!out.became_cancelled);

        let rec = tree.get("child_1").expect("exists");
        assert_eq!(rec.display_title(), "Test investigator");
        assert!(rec.can_cancel);
        assert_eq!(rec.state, SubagentWorkState::Running);
        assert_eq!(
            tree.effective_cwd("child_1", Some(root_cwd)),
            Some(PathBuf::from("/workspace/repo/.worktrees/wt1"))
        );
        // Empty additional_directories explicitly overrides parent's additional dirs.
        assert_eq!(
            tree.effective_additional_dirs("child_1", &root_extra),
            Vec::<PathBuf>::new()
        );

        // Clearing additional_directories restores inheritance independently of cwd.
        let clear_dirs = SubagentUpdate::new("child_1").additional_directories(None);
        tree.apply_update("root", &clear_dirs, false)
            .expect("patched");
        assert_eq!(
            tree.effective_additional_dirs("child_1", &root_extra),
            root_extra
        );
        assert_eq!(
            tree.effective_cwd("child_1", Some(root_cwd)),
            Some(PathBuf::from("/workspace/repo/.worktrees/wt1"))
        );

        // Replacing capabilities with empty object disables cancel.
        let drop_cancel =
            SubagentUpdate::new("child_1").capabilities(SubagentSessionCapabilities::new());
        tree.apply_update("root", &drop_cancel, false)
            .expect("patched");
        assert!(!tree.get("child_1").expect("exists").can_cancel);

        // Idle with cancelled sets became_cancelled.
        let cancelled = SubagentUpdate::new("child_1").state(StateUpdate::Idle(
            IdleStateUpdate::new().stop_reason(IdleStopReason::Cancelled),
        ));
        let out = tree
            .apply_update("root", &cancelled, false)
            .expect("cancelled");
        assert!(out.became_cancelled);
        assert!(tree.get("child_1").expect("exists").state.is_cancelled());
    }

    #[test]
    fn subagent_rejects_self_parent_reparent_and_cycles() {
        let mut tree = SubagentTree::new();
        assert_eq!(
            tree.apply_update("a", &SubagentUpdate::new("a"), false),
            Err(SubagentUpdateRejected::SelfParent)
        );
        tree.apply_update("root", &SubagentUpdate::new("coord"), false)
            .expect("coord");
        tree.apply_update("coord", &SubagentUpdate::new("worker"), false)
            .expect("worker");

        // Cannot move worker to root.
        assert_eq!(
            tree.apply_update("root", &SubagentUpdate::new("worker"), false),
            Err(SubagentUpdateRejected::ReparentAttempt)
        );
        // Cannot create cycle worker -> root (already fails cycle or reparent).
        assert_eq!(
            tree.apply_update("worker", &SubagentUpdate::new("coord"), false),
            Err(SubagentUpdateRejected::ReparentAttempt)
        );

        let crumbs = tree.breadcrumbs("worker", "root", "Main Chat");
        assert_eq!(
            crumbs,
            vec![
                (None, "Main Chat".to_string()),
                (Some("coord".to_string()), "Subagent #1".to_string()),
                (Some("worker".to_string()), "Subagent #2".to_string()),
            ]
        );

        let pre = tree.preorder_summaries("root", None);
        assert_eq!(pre.len(), 2);
        assert_eq!(pre[0].session_id, "coord");
        assert_eq!(pre[0].depth, 0);
        assert_eq!(pre[1].session_id, "worker");
        assert_eq!(pre[1].depth, 1);
    }

    #[test]
    fn historical_replay_does_not_grant_capabilities_or_live_running_state() {
        let mut tree = SubagentTree::new();
        let hist = SubagentUpdate::new("child_h")
            .title("Old worker")
            .capabilities(
                SubagentSessionCapabilities::new().cancel(SessionCancelCapabilities::new()),
            )
            .state(StateUpdate::Running(RunningStateUpdate::new()));

        tree.apply_update("root", &hist, true)
            .expect("historical ok");
        let rec = tree.get("child_h").expect("exists");
        assert!(!rec.can_cancel, "historical capabilities must not be live");
        assert_eq!(
            rec.state,
            SubagentWorkState::Unconfirmed,
            "historical running state must not confirm live activity"
        );

        // Historical error outcome is preserved as recorded outcome.
        let err_upd = SubagentUpdate::new("child_err").state(StateUpdate::Idle(
            IdleStateUpdate::new().stop_reason(IdleStopReason::Error(
                ErrorStopReason::new().error(agent_client_protocol::v1::schema::Error::new(
                    -32000,
                    "Auth failed",
                )),
            )),
        ));
        tree.apply_update("root", &err_upd, true)
            .expect("historical err");
        let err_rec = tree.get("child_err").expect("exists");
        assert!(err_rec.state.is_error());
        assert_eq!(err_rec.state.error_message(), Some("Auth failed"));

        // Disconnect clears active state to Disconnected, preserves idle outcomes.
        tree.apply_update(
            "root",
            &SubagentUpdate::new("child_h").state(StateUpdate::Unknown(UnknownStateUpdate::new())),
            false,
        )
        .expect("unknown");
        assert_eq!(
            tree.get("child_h").expect("exists").state,
            SubagentWorkState::Unknown
        );
        tree.apply_update(
            "root",
            &SubagentUpdate::new("child_h")
                .state(StateUpdate::Running(RunningStateUpdate::new()))
                .capabilities(
                    SubagentSessionCapabilities::new().cancel(SessionCancelCapabilities::new()),
                ),
            false,
        )
        .expect("running");
        tree.mark_disconnected();
        assert_eq!(
            tree.get("child_h").expect("exists").state,
            SubagentWorkState::Disconnected
        );
        assert!(!tree.get("child_h").expect("exists").can_cancel);
        assert!(tree.get("child_err").expect("exists").state.is_error());
    }
}
