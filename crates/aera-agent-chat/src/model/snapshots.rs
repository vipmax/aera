use std::collections::{HashMap, HashSet};

use serde::Serialize;

use super::{
    AuthorRole, BlockKind, BlockPayload, ChatBlockItem, ChatSessionModel, ListOp,
    PersistedChatSession, PreparedToolBlob, SavedEditedFilesTurn, SavedTurnTimestamp,
    SavedUserCheckpoint, SavedUserTurnImages, ToolBadge, ToolCallBlock, ToolDiff, ToolStatus,
    compact_and_extract_tool_blob, decode_persisted_image, strip_injected_system_instructions,
};

#[derive(Serialize)]
struct PersistedChatSessionRef<'a> {
    items: Vec<&'a ChatBlockItem>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    checkpoints: &'a HashMap<i32, crate::turn_diff::TurnCheckpoint>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    turn_timestamps: &'a HashMap<i32, i64>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    collapsed_groups: &'a HashMap<i32, Vec<ChatBlockItem>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_msg_key: Option<&'a str>,
}

fn clone_item_for_persistence(item: &ChatBlockItem) -> ChatBlockItem {
    let payload = match &item.payload {
        BlockPayload::ToolCall(tool)
            if matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
                && tool.body_blob.is_some() =>
        {
            let stripped_diffs = tool
                .diffs
                .iter()
                .map(|d| ToolDiff {
                    path: d.path.clone(),
                    old_text: None,
                    new_text: String::new(),
                    hunks: Vec::new(),
                    added_lines: d.added_lines,
                    deleted_lines: d.deleted_lines,
                })
                .collect();
            BlockPayload::ToolCall(Box::new(ToolCallBlock {
                tool_id: tool.tool_id.clone(),
                badge: tool.badge,
                status: tool.status,
                title: tool.title.clone(),
                file_path: tool.file_path.clone(),
                detail: String::new(),
                diffs: stripped_diffs,
                body_blob: tool.body_blob.clone(),
                content_revision: tool.content_revision,
            }))
        }
        BlockPayload::Image(img) => {
            let data = img.data.as_ref().map(|persisted| super::PersistedImage {
                // Keep `img.image` (`Arc<gpui::Image>`) so `aera-db` reads raw bytes directly
                // without cloning multi-MB base64 on the UI thread or decoding base64 again.
                data: if img.image.is_some() {
                    String::new()
                } else {
                    persisted.data.clone()
                },
                mime_type: persisted.mime_type.clone(),
                hash: persisted.hash.clone(),
            });
            BlockPayload::Image(Box::new(super::ImageBlock {
                image: img.image.clone(),
                size: img.size,
                data,
                source_uri: img.source_uri.clone(),
                alt: img.alt.clone(),
                zoom: img.zoom,
            }))
        }
        BlockPayload::EditedFiles(summary) if summary.fallback_diffs_blob.is_some() => {
            BlockPayload::EditedFiles(Box::new(crate::turn_diff::EditedFilesSummary {
                files: summary.files.clone(),
                raw_diff: summary.raw_diff.clone(),
                fallback_diffs: Vec::new(),
                fallback_diffs_blob: summary.fallback_diffs_blob.clone(),
                is_reverted: summary.is_reverted,
                checkpoint_reverted: summary.checkpoint_reverted,
                can_revert: summary.can_revert,
                backend_state: summary.backend_state.clone(),
            }))
        }
        BlockPayload::SubagentCard(card) => {
            let mut normalized = card.as_ref().clone();
            normalized.can_cancel = false;
            normalized.has_pending_approval = false;
            if normalized.state.is_active() {
                normalized.state = super::SubagentWorkState::Unconfirmed;
            }
            BlockPayload::SubagentCard(Box::new(normalized))
        }
        other => other.clone(),
    };
    ChatBlockItem {
        id: item.id,
        turn_id: item.turn_id,
        group_id: item.group_id,
        author: item.author,
        is_first_in_turn: item.is_first_in_turn,
        is_last_in_turn: item.is_last_in_turn,
        expanded: item.expanded,
        content_revision: item.content_revision,
        payload,
    }
}

/// Result of compacting completed/failed tool bodies inside a [`PersistedChatSession`] off the UI thread.
pub(crate) struct CompactedSessionToolBlobs {
    pub(crate) tool_blobs: Vec<PreparedToolBlob>,
    pub(crate) root_hashes: Vec<(u64, u64, String)>,
    pub(crate) subagent_hashes: Vec<(String, Vec<(u64, u64, String)>)>,
}

fn compact_session_tool_blobs_inner(
    session: &mut PersistedChatSession,
    skip_turn_id: Option<i32>,
    blobs: &mut Vec<PreparedToolBlob>,
    hashes: &mut Vec<(u64, u64, String)>,
) {
    for item in session
        .items
        .iter_mut()
        .chain(session.collapsed_groups.values_mut().flatten())
    {
        if Some(item.turn_id) == skip_turn_id {
            continue;
        }
        let item_id = item.id;
        if let Some(tool) = item.as_tool_call_mut()
            && matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
            && tool.body_blob.is_none()
            && tool.has_loaded_body()
        {
            let rev = tool.content_revision;
            if let Some(blob) = compact_and_extract_tool_blob(tool) {
                hashes.push((item_id, rev, blob.hash.clone()));
                blobs.push(blob);
            }
        }
    }
}

/// Runs diff compaction, JSON serialization, and SHA-256 hashing for newly completed tool calls
/// inside a cloned [`PersistedChatSession`] so the UI thread never blocks after ACP replay or turns.
pub(crate) fn compact_persisted_session_tool_blobs(
    session: &mut PersistedChatSession,
    skip_turn_id: Option<i32>,
    subagent_skip_turns: &HashMap<String, i32>,
) -> CompactedSessionToolBlobs {
    let mut tool_blobs = Vec::new();
    let mut root_hashes = Vec::new();
    compact_session_tool_blobs_inner(session, skip_turn_id, &mut tool_blobs, &mut root_hashes);
    let mut subagent_hashes = Vec::new();
    for sub in &mut session.subagents {
        let child_skip = subagent_skip_turns.get(&sub.session_id).copied();
        let mut child_hashes = Vec::new();
        compact_session_tool_blobs_inner(
            &mut sub.session,
            child_skip,
            &mut tool_blobs,
            &mut child_hashes,
        );
        if !child_hashes.is_empty() {
            subagent_hashes.push((sub.session_id.clone(), child_hashes));
        }
    }
    CompactedSessionToolBlobs {
        tool_blobs,
        root_hashes,
        subagent_hashes,
    }
}

pub(crate) struct RestoredSessionParts {
    pub(crate) list_op: ListOp,
    pub(crate) composer_draft: Option<super::PersistedComposerDraft>,
    pub(crate) queued_prompts: Vec<super::PersistedComposerDraft>,
    pub(crate) subagents: Vec<super::PersistedSubagentSession>,
}

impl ChatSessionModel {
    /// Captures a structured persistence snapshot for background serialization on `aera-db`
    /// without running `serde_json::to_string` synchronously on the UI thread.
    pub fn to_persisted_session(&self) -> PersistedChatSession {
        let items: Vec<ChatBlockItem> = self
            .items
            .iter()
            .filter(|item| !item.is_loading())
            .map(clone_item_for_persistence)
            .collect();
        let collapsed_groups: HashMap<i32, Vec<ChatBlockItem>> = self
            .collapsed_groups
            .iter()
            .map(|(&gid, children)| {
                (
                    gid,
                    children.iter().map(clone_item_for_persistence).collect(),
                )
            })
            .collect();
        let active_msg_key = self
            .is_streaming
            .then_some(self.active_msg_key.as_deref())
            .flatten()
            .map(ToString::to_string);
        PersistedChatSession {
            items,
            checkpoints: self.checkpoints.clone(),
            turn_timestamps: self.turn_timestamps.clone(),
            collapsed_groups,
            active_msg_key,
            composer_draft: None,
            queued_prompts: Vec::new(),
            subagents: Vec::new(),
        }
    }

    pub fn serialize_items(&self) -> String {
        let persistable: Vec<&ChatBlockItem> = self
            .items
            .iter()
            .filter(|item| !item.is_loading())
            .collect();
        let active_msg_key = self
            .is_streaming
            .then_some(self.active_msg_key.as_deref())
            .flatten();
        let snapshot = PersistedChatSessionRef {
            items: persistable,
            checkpoints: &self.checkpoints,
            turn_timestamps: &self.turn_timestamps,
            collapsed_groups: &self.collapsed_groups,
            active_msg_key,
        };
        serde_json::to_string(&snapshot).unwrap_or_else(|_| "[]".to_string())
    }

    pub fn restore_items(&mut self, json: &str) -> ListOp {
        self.restore_session(json).list_op
    }

    pub(crate) fn restore_session(&mut self, json: &str) -> RestoredSessionParts {
        let Some(session) = PersistedChatSession::from_json(json) else {
            return RestoredSessionParts {
                list_op: ListOp::Reset(self.items.len()),
                composer_draft: None,
                queued_prompts: Vec::new(),
                subagents: Vec::new(),
            };
        };
        self.restore_persisted_session(session)
    }

    pub(crate) fn restore_persisted_session(
        &mut self,
        mut session: PersistedChatSession,
    ) -> RestoredSessionParts {
        let composer_draft = session.composer_draft.take().filter(|d| !d.is_empty());
        let queued_prompts = std::mem::take(&mut session.queued_prompts)
            .into_iter()
            .filter(|d| !d.is_empty())
            .collect();
        let subagents = std::mem::take(&mut session.subagents);
        session.items.retain_mut(|item| {
            if item.is_loading() {
                return false;
            }
            if item
                .as_session_message()
                .is_some_and(|msg| msg.markdown.trim().is_empty())
            {
                return false;
            }
            if item.author == AuthorRole::User
                && let BlockPayload::Text {
                    kind: super::TextKind::Paragraph,
                    markdown,
                    raw_override,
                } = &mut item.payload
            {
                let cleaned_md = strip_injected_system_instructions(markdown);
                let cleaned_raw = raw_override
                    .as_deref()
                    .map(strip_injected_system_instructions);
                *markdown = cleaned_md.into_boxed_str();
                *raw_override = cleaned_raw
                    .filter(|raw| raw != markdown.as_ref())
                    .map(String::into_boxed_str);
                let raw_is_empty = raw_override.as_deref().is_none_or(|r| r.trim().is_empty());
                if markdown.trim().is_empty() && raw_is_empty {
                    return false;
                }
                item.bump_content_revision();
            }
            true
        });

        let collapsed_group_ids: HashSet<i32> = session
            .items
            .iter()
            .filter(|item| item.kind() == BlockKind::ToolGroup && !item.expanded)
            .map(|item| item.group_id)
            .collect();
        session.collapsed_groups.retain(|&gid, children| {
            if !collapsed_group_ids.contains(&gid) {
                return false;
            }
            children.retain(|child| !child.is_loading());
            for child in children.iter_mut() {
                child.group_id = gid;
            }
            !children.is_empty()
        });

        let mut max_id = 0u64;
        let mut max_group = 0i32;
        for item in session
            .items
            .iter_mut()
            .chain(session.collapsed_groups.values_mut().flatten())
        {
            max_id = max_id.max(item.id);
            max_group = max_group.max(item.group_id);
            match &mut item.payload {
                BlockPayload::Image(img) => {
                    img.zoom = img
                        .zoom
                        .and_then(crate::inline_image::persisted_inline_zoom);
                    if img.image.is_none()
                        && let Some(ref mut persisted) = img.data
                    {
                        let (decoded, measured) =
                            decode_persisted_image(&persisted.data, &persisted.mime_type);
                        img.image = decoded;
                        if img.size.is_none() {
                            img.size = measured;
                        }
                        // Once decoded into `img.image`, already-hashed blobs live in
                        // `agent_session_images`; drop the duplicate base64 string from RAM.
                        if img.image.is_some() && persisted.hash.is_some() {
                            persisted.data = String::new();
                        }
                    }
                    if img.size.is_none()
                        && let Some(ref gpui_img) = img.image
                    {
                        img.size = crate::model::probe_image_dimensions(gpui_img.bytes());
                    }
                }
                BlockPayload::Plan(plan) => {
                    for line in &mut plan.lines {
                        line.mark = if line.done {
                            "✓"
                        } else if line.in_progress {
                            "●"
                        } else {
                            "○"
                        };
                    }
                }
                BlockPayload::ToolCall(tool) => {
                    for diff in &mut tool.diffs {
                        diff.backfill_line_counts();
                    }
                }
                BlockPayload::SubagentCard(card) => {
                    card.can_cancel = false;
                    card.has_pending_approval = false;
                    if card.state.is_active() {
                        card.state = super::SubagentWorkState::Unconfirmed;
                    }
                }
                _ => {}
            }
        }
        self.items = session.items;
        self.pending_session_messages.clear();
        self.collapsed_groups = session.collapsed_groups;
        self.checkpoints = session.checkpoints;
        self.turn_timestamps = session.turn_timestamps;
        self.next_turn_id = 1;
        self.normalize_turn_ids_monotonically();
        self.recompute_turn_boundaries();
        self.next_item_id = max_id.saturating_add(1);
        self.next_group_id = max_group.saturating_add(1);
        self.next_thought_seq = self
            .items
            .iter()
            .chain(self.collapsed_groups.values().flatten())
            .filter_map(|i| {
                i.tool_id()
                    .strip_prefix("__aera_thought_")
                    .and_then(|s| s.parse::<u64>().ok())
            })
            .max()
            .unwrap_or(0);
        self.is_streaming = false;
        self.loading_placeholder_idx = None;
        self.reset_turn_streaming_state();
        self.rebuild_tool_and_group_indices();
        self.resume_trailing_agent_turn_state(session.active_msg_key);
        RestoredSessionParts {
            list_op: ListOp::Reset(self.items.len()),
            composer_draft,
            queued_prompts,
            subagents,
        }
    }

    fn resume_trailing_agent_turn_state(&mut self, persisted_msg_key: Option<String>) {
        let Some(last) = self.items.last() else {
            return;
        };
        if last.author != AuthorRole::Agent {
            return;
        }
        let tail_turn_id = last.turn_id;
        self.current_turn_id = tail_turn_id;
        self.current_turn_role = Some(AuthorRole::Agent);

        let turn_range = self.turn_slice_range(tail_turn_id);
        let Some(last_content_idx) = (turn_range.start..turn_range.end)
            .rev()
            .find(|&idx| self.items[idx].kind() != BlockKind::EditedFiles)
        else {
            return;
        };

        let last_kind = self.items[last_content_idx].kind();
        let last_group_id = self.items[last_content_idx].group_id;

        if last_kind == BlockKind::ToolGroup
            || (last_kind == BlockKind::ToolCall && last_group_id > 0)
        {
            let Some(header_idx) = (turn_range.start..=last_content_idx).rev().find(|&idx| {
                self.items[idx].kind() == BlockKind::ToolGroup
                    && self.items[idx].group_id == last_group_id
            }) else {
                return;
            };
            self.active_group_id = Some(last_group_id);
            self.active_group_header_idx = Some(header_idx);
            self.active_group_started_at = self.items[header_idx]
                .tool_group_elapsed_secs()
                .and_then(|secs| {
                    std::time::Instant::now()
                        .checked_sub(std::time::Duration::from_secs(u64::from(secs)))
                })
                .or_else(|| Some(std::time::Instant::now()));
            self.active_group_counts.clear();

            let mut counts: Vec<(String, usize)> = Vec::new();
            let mut bump = |cat: &str| {
                if let Some((_, count)) = counts.iter_mut().find(|(c, _)| c == cat) {
                    *count += 1;
                } else {
                    counts.push((cat.to_string(), 1));
                }
            };

            let mut last_thought: Option<(String, bool)> = None;
            if let Some(children) = self.collapsed_groups.get(&last_group_id) {
                for child in children {
                    if let Some(tool) = child.as_tool_call() {
                        bump(tool.badge.group_label());
                        last_thought = active_in_progress_thought(tool);
                    }
                }
            } else if self.items[header_idx].expanded {
                for item in &self.items[(header_idx + 1)..=last_content_idx] {
                    if item.kind() != BlockKind::ToolCall || item.group_id != last_group_id {
                        break;
                    }
                    if let Some(tool) = item.as_tool_call() {
                        bump(tool.badge.group_label());
                        last_thought = active_in_progress_thought(tool);
                    }
                }
            }

            if counts.is_empty() {
                counts = parse_group_counts_from_title(self.items[header_idx].tool_title());
            }
            self.active_group_counts = counts;

            if let Some((thought_id, title_locked)) = last_thought {
                self.active_thought_id = Some(thought_id);
                self.active_thought_group_id = Some(last_group_id);
                self.active_thought_title_locked = title_locked;
            }
            return;
        }

        if last_kind == BlockKind::Plan {
            self.active_plan_idx = Some(last_content_idx);
            return;
        }

        if is_markdown_message_block(&self.items[last_content_idx]) {
            let mut run_start = last_content_idx;
            while run_start > turn_range.start
                && is_markdown_message_block(&self.items[run_start - 1])
            {
                run_start -= 1;
            }
            let tail_len = (last_content_idx + 1 - run_start).min(2);
            let tail_start = last_content_idx + 1 - tail_len;
            let mut buf = String::new();
            for (offset, item) in self.items[tail_start..=last_content_idx].iter().enumerate() {
                if offset > 0 {
                    buf.push_str("\n\n");
                }
                push_item_markdown_source(item, &mut buf);
            }
            if !buf.is_empty() {
                self.active_msg_key =
                    Some(persisted_msg_key.unwrap_or_else(|| format!("turn-{tail_turn_id}")));
                self.active_msg_start_idx = Some(tail_start);
                self.active_msg_len = tail_len;
                self.active_markdown_buf = buf;
                self.active_tail_is_open_code = self.items[last_content_idx]
                    .as_code()
                    .is_some_and(|code| !code.fence_closed);
                self.active_code_had_trailing_nl = false;
            }
        }
    }

    pub fn tool_diffs_snapshot(&self) -> Vec<(Vec<ToolDiff>, Option<String>)> {
        let mut out = Vec::new();
        for item in &self.items {
            match &item.payload {
                BlockPayload::ToolCall(tool) if tool.badge == ToolBadge::Edit => {
                    out.push((tool.diffs.clone(), tool.body_blob.clone()));
                }
                BlockPayload::ToolGroup { .. } => {
                    if let Some(children) = self.collapsed_groups.get(&item.group_id) {
                        for child in children {
                            if let Some(tool) = child.as_tool_call()
                                && tool.badge == ToolBadge::Edit
                            {
                                out.push((tool.diffs.clone(), tool.body_blob.clone()));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        out
    }

    pub fn restore_tool_diffs(&mut self, saved: &[(Vec<ToolDiff>, Option<String>)]) {
        if saved.is_empty() {
            return;
        }
        let mut ix = 0usize;
        for item in &mut self.items {
            let gid = item.group_id;
            match &mut item.payload {
                BlockPayload::ToolCall(tool) if tool.badge == ToolBadge::Edit => {
                    if let Some((diffs, body_blob)) = saved.get(ix)
                        && tool.diffs.is_empty()
                        && !diffs.is_empty()
                    {
                        let restoring_offloaded_diffs =
                            body_blob.is_some() && !diffs.iter().any(ToolDiff::has_content);
                        tool.diffs.clone_from(diffs);
                        if restoring_offloaded_diffs {
                            tool.body_blob.clone_from(body_blob);
                            tool.detail.clear();
                        } else {
                            tool.body_blob = None;
                        }
                        tool.bump_revision();
                    }
                    ix += 1;
                }
                BlockPayload::ToolGroup { .. } => {
                    if let Some(children) = self.collapsed_groups.get_mut(&gid) {
                        for child in children {
                            let Some(tool) = child.as_tool_call() else {
                                continue;
                            };
                            if tool.badge != ToolBadge::Edit {
                                continue;
                            }
                            if tool.diffs.is_empty()
                                && let Some((diffs, body_blob)) = saved.get(ix)
                                && !diffs.is_empty()
                                && let Some(tool) = child.as_tool_call_mut()
                            {
                                let restoring_offloaded_diffs =
                                    body_blob.is_some() && !diffs.iter().any(ToolDiff::has_content);
                                tool.diffs.clone_from(diffs);
                                if restoring_offloaded_diffs {
                                    tool.body_blob.clone_from(body_blob);
                                    tool.detail.clear();
                                } else {
                                    tool.body_blob = None;
                                }
                                tool.bump_revision();
                            }
                            ix += 1;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Compacts diffs to `-U3` hunks and populates deterministic `body_blob` hashes on newly
    /// completed/failed tool calls (excluding an optional actively-streaming turn) right before
    /// persisting to SQLite. Returns the newly extracted blobs so the DB queue preserves them
    /// across coalesced upserts without re-serializing on the worker thread.
    pub fn prepare_completed_tools_for_persistence(
        &mut self,
        skip_turn_id: Option<i32>,
    ) -> Vec<PreparedToolBlob> {
        let mut prepared = Vec::new();
        for item in self
            .items
            .iter_mut()
            .chain(self.collapsed_groups.values_mut().flatten())
        {
            if Some(item.turn_id) == skip_turn_id {
                continue;
            }
            if let Some(tool) = item.as_tool_call_mut()
                && matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
                && tool.body_blob.is_none()
                && tool.has_loaded_body()
                && let Some(blob) = compact_and_extract_tool_blob(tool)
            {
                prepared.push(blob);
            }
        }
        prepared
    }

    /// Applies content-addressed `body_blob` hashes computed on a background thread back onto
    /// matching live tool calls, skipping any tool whose `content_revision` changed in the meantime.
    pub fn apply_prepared_tool_hashes(&mut self, hashes: &[(u64, u64, String)]) {
        if hashes.is_empty() {
            return;
        }
        // Small slices stay in L1 cache with zero heap allocation; use a map only for bulk updates.
        let by_id: Option<HashMap<u64, (u64, &str)>> = (hashes.len() > 16).then(|| {
            hashes
                .iter()
                .map(|(item_id, rev, hash)| (*item_id, (*rev, hash.as_str())))
                .collect()
        });
        for item in self
            .items
            .iter_mut()
            .chain(self.collapsed_groups.values_mut().flatten())
        {
            let matched = if let Some(ref map) = by_id {
                map.get(&item.id).copied()
            } else {
                hashes
                    .iter()
                    .find(|(item_id, _, _)| *item_id == item.id)
                    .map(|(_, rev, hash)| (*rev, hash.as_str()))
            };
            let Some((expected_rev, hash)) = matched else {
                continue;
            };
            if let Some(tool) = item.as_tool_call_mut()
                && matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
                && tool.body_blob.is_none()
                && tool.content_revision == expected_rev
            {
                tool.body_blob = Some(hash.to_string());
            }
        }
    }

    /// Evicts loaded bodies from collapsed completed/failed tool calls once backed by `body_blob`.
    /// Returns evicted item IDs so UI multibuffer caches can be dropped.
    pub fn offload_collapsed_tools(&mut self, skip_turn_id: Option<i32>) -> Vec<u64> {
        let mut evicted_ids = Vec::new();
        for item in &mut self.items {
            if item.expanded || Some(item.turn_id) == skip_turn_id {
                continue;
            }
            let item_id = item.id;
            if let Some(tool) = item.as_tool_call_mut()
                && matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
                && tool.body_blob.is_some()
                && tool.has_loaded_body()
            {
                tool.evict_body();
                evicted_ids.push(item_id);
            }
        }
        for children in self.collapsed_groups.values_mut() {
            for item in children {
                if Some(item.turn_id) == skip_turn_id {
                    continue;
                }
                let item_id = item.id;
                if let Some(tool) = item.as_tool_call_mut()
                    && matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
                    && tool.body_blob.is_some()
                    && tool.has_loaded_body()
                {
                    tool.evict_body();
                    evicted_ids.push(item_id);
                }
            }
        }
        evicted_ids
    }

    /// Releases duplicate base64 strings from live `ImageBlock`s that already have a decoded
    /// `Arc<gpui::Image>` and content hash, reclaiming RAM once persisted.
    pub fn release_persisted_image_base64(&mut self) {
        for item in self
            .items
            .iter_mut()
            .chain(self.collapsed_groups.values_mut().flatten())
        {
            if let Some(img) = item.as_image_mut()
                && img.image.is_some()
                && let Some(ref mut persisted) = img.data
                && persisted.hash.is_some()
                && !persisted.data.is_empty()
            {
                persisted.data = String::new();
            }
        }
    }

    /// Evicts a single tool call's body from RAM if it is collapsed and already backed by `body_blob`.
    pub fn evict_tool_call_body_if_persisted(&mut self, item_id: u64) -> bool {
        if let Some((_, _, expanded, tool)) = self.find_tool_call_mut_by_id(item_id)
            && !expanded
            && matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
            && tool.body_blob.is_some()
            && tool.has_loaded_body()
        {
            tool.evict_body();
            return true;
        }
        false
    }

    /// Evicts loaded bodies of all persisted tools inside a collapsed `ToolGroup`,
    /// returning all child item IDs in the group so UI multibuffer caches can be dropped.
    pub fn evict_tool_group_children_bodies(&mut self, group_id: i32) -> Vec<u64> {
        let Some(children) = self.collapsed_groups.get_mut(&group_id) else {
            return Vec::new();
        };
        let mut child_ids = Vec::with_capacity(children.len());
        for item in children {
            let item_id = item.id;
            child_ids.push(item_id);
            if let Some(tool) = item.as_tool_call_mut()
                && matches!(tool.status, ToolStatus::Completed | ToolStatus::Failed)
                && tool.body_blob.is_some()
                && tool.has_loaded_body()
            {
                tool.evict_body();
            }
        }
        child_ids
    }

    #[must_use]
    pub fn expanded_offloaded_tool_calls(&self) -> Vec<(u64, String)> {
        self.items
            .iter()
            .filter_map(|item| {
                if !item.expanded {
                    return None;
                }
                let tool = item.as_tool_call()?;
                tool.is_body_offloaded()
                    .then(|| tool.body_blob.clone().map(|hash| (item.id, hash)))
                    .flatten()
            })
            .collect()
    }

    #[must_use]
    pub fn find_tool_call_by_id(&self, item_id: u64) -> Option<(i32, bool, &ToolCallBlock)> {
        for item in self
            .items
            .iter()
            .chain(self.collapsed_groups.values().flatten())
        {
            if item.id == item_id
                && let Some(tool) = item.as_tool_call()
            {
                return Some((item.turn_id, item.expanded, tool));
            }
        }
        None
    }

    /// Finds a mutable `ToolCallBlock` by item ID across top-level items and collapsed groups.
    /// Returns `(top_level_index, turn_id, expanded, tool)`.
    pub fn find_tool_call_mut_by_id(
        &mut self,
        item_id: u64,
    ) -> Option<(Option<usize>, i32, bool, &mut ToolCallBlock)> {
        if let Some(idx) = self.items.iter().position(|b| b.id == item_id) {
            let item = &mut self.items[idx];
            let turn_id = item.turn_id;
            let expanded = item.expanded;
            if let Some(tool) = item.as_tool_call_mut() {
                return Some((Some(idx), turn_id, expanded, tool));
            }
            return None;
        }
        for item in self.collapsed_groups.values_mut().flatten() {
            if item.id == item_id {
                let turn_id = item.turn_id;
                let expanded = item.expanded;
                if let Some(tool) = item.as_tool_call_mut() {
                    return Some((None, turn_id, expanded, tool));
                }
                return None;
            }
        }
        None
    }

    pub fn user_images_snapshot(&self) -> Vec<SavedUserTurnImages> {
        let mut turns = Vec::new();
        let mut idx = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author;
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            let mut text_parts = Vec::new();
            let mut images = Vec::new();
            let mut first_image_pos: Option<usize> = None;
            let mut first_text_pos: Option<usize> = None;
            for (pos, item) in slice.iter().enumerate() {
                if let Some(img) = item.as_image() {
                    if img.image.is_some() || img.data.is_some() || img.source_uri.is_some() {
                        if first_image_pos.is_none() {
                            first_image_pos = Some(pos);
                        }
                        images.push(item.clone());
                    }
                } else if let Some(files) = item.as_files() {
                    if !files.files.is_empty() {
                        if first_image_pos.is_none() {
                            first_image_pos = Some(pos);
                        }
                        images.push(item.clone());
                    }
                } else {
                    let trimmed = item.raw_text().trim();
                    if !trimmed.is_empty() {
                        if first_text_pos.is_none() {
                            first_text_pos = Some(pos);
                        }
                        text_parts.push(trimmed);
                    }
                }
            }
            turns.push(SavedUserTurnImages {
                text_signature: text_parts.join("\n"),
                insert_before_text: match (first_image_pos, first_text_pos) {
                    (Some(i), Some(t)) => i < t,
                    _ => true,
                },
                images,
            });
        }
        turns
    }

    pub fn restore_user_images(&mut self, saved_turns: &[SavedUserTurnImages]) {
        if !saved_turns.iter().any(|t| !t.images.is_empty()) {
            return;
        }

        #[allow(clippy::items_after_statements)]
        #[derive(Debug)]
        struct ReplayedUserTurn {
            turn_id: i32,
            start_idx: usize,
            end_idx: usize,
            text_signature: String,
            has_images: bool,
        }

        let mut replayed = Vec::new();
        let mut idx = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author;
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_images = slice
                .iter()
                .any(|b| matches!(b.kind(), BlockKind::Image | BlockKind::Files));
            let text_signature = slice
                .iter()
                .filter(|b| !matches!(b.kind(), BlockKind::Image | BlockKind::Files))
                .map(|b| b.raw_text().trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            replayed.push(ReplayedUserTurn {
                turn_id,
                start_idx: start,
                end_idx: idx,
                text_signature,
                has_images,
            });
        }

        // Map each saved user turn index -> Option<replayed user turn index>.
        let mut saved_to_replayed: Vec<Option<usize>> = vec![None; saved_turns.len()];
        let mut replayed_used = vec![false; replayed.len()];

        // Pass 1: pair replayed turns that already have images so they are never duplicated.
        for (s_ix, saved) in saved_turns.iter().enumerate() {
            if saved.images.is_empty() {
                continue;
            }
            if let Some(r) = replayed.get(s_ix)
                && !replayed_used[s_ix]
                && r.has_images
                && (saved.text_signature == r.text_signature || saved.text_signature.is_empty())
            {
                saved_to_replayed[s_ix] = Some(s_ix);
                replayed_used[s_ix] = true;
                continue;
            }
            if !saved.text_signature.is_empty()
                && let Some(r_ix) = replayed.iter().enumerate().position(|(r_ix, r)| {
                    !replayed_used[r_ix] && r.has_images && r.text_signature == saved.text_signature
                })
            {
                saved_to_replayed[s_ix] = Some(r_ix);
                replayed_used[r_ix] = true;
            }
        }

        // Pass 2: match remaining saved turns monotonically by text signature.
        let mut cursor = 0usize;
        for (s_ix, saved) in saved_turns.iter().enumerate() {
            if saved_to_replayed[s_ix].is_some() || saved.text_signature.is_empty() {
                if let Some(r_ix) = saved_to_replayed[s_ix] {
                    cursor = cursor.max(r_ix + 1);
                }
                continue;
            }
            if let Some(r_ix) = (cursor..replayed.len()).find(|&r_ix| {
                !replayed_used[r_ix] && replayed[r_ix].text_signature == saved.text_signature
            }) {
                saved_to_replayed[s_ix] = Some(r_ix);
                replayed_used[r_ix] = true;
                cursor = r_ix + 1;
            }
        }

        // Pass 3: positional fallback when user turn counts match or an unmatched turn sits between bounds.
        if saved_turns.len() == replayed.len() {
            for s_ix in 0..saved_turns.len() {
                if saved_to_replayed[s_ix].is_none() && !replayed_used[s_ix] {
                    saved_to_replayed[s_ix] = Some(s_ix);
                    replayed_used[s_ix] = true;
                }
            }
        } else {
            for s_ix in 0..saved_turns.len() {
                if saved_to_replayed[s_ix].is_some() || saved_turns[s_ix].images.is_empty() {
                    continue;
                }
                let lower = saved_to_replayed[..s_ix]
                    .iter()
                    .flatten()
                    .copied()
                    .max()
                    .map_or(0, |r| r + 1);
                let upper = saved_to_replayed[s_ix + 1..]
                    .iter()
                    .flatten()
                    .copied()
                    .min()
                    .unwrap_or(replayed.len());
                if let Some(r_ix) =
                    (lower..upper).find(|&r_ix| !replayed_used[r_ix] && !replayed[r_ix].has_images)
                {
                    saved_to_replayed[s_ix] = Some(r_ix);
                    replayed_used[r_ix] = true;
                }
            }
        }

        // Build list of insertions `(insert_idx, orig_ix, turn_id, images)` and apply from back to front.
        let mut insertions: Vec<(usize, usize, i32, Vec<ChatBlockItem>)> = Vec::new();
        for (s_ix, saved) in saved_turns.iter().enumerate() {
            if saved.images.is_empty() {
                continue;
            }
            if let Some(r_ix) = saved_to_replayed[s_ix] {
                let target = &replayed[r_ix];
                if target.has_images {
                    let mut saved_iter = saved.images.iter();
                    for item in &mut self.items[target.start_idx..target.end_idx] {
                        let Some(replayed_img) = item.as_image() else {
                            continue;
                        };
                        let Some(saved_item) = saved_iter.next() else {
                            continue;
                        };
                        if replayed_img.zoom.is_none()
                            && let Some(zoom) = saved_item.as_image().and_then(|img| img.zoom)
                            && let Some(replayed_img) = item.as_image_mut()
                        {
                            replayed_img.zoom = Some(zoom);
                        }
                    }
                    continue;
                }
                let insert_idx = if saved.insert_before_text {
                    target.start_idx
                } else {
                    target.end_idx
                };
                insertions.push((insert_idx, s_ix, target.turn_id, saved.images.clone()));
            } else {
                // Image-only turn omitted by ACP replay: insert right before the next matched user turn,
                // or at index 0 if before all turns, or after the previous matched user turn's reply.
                let next_r = saved_to_replayed[s_ix + 1..]
                    .iter()
                    .flatten()
                    .copied()
                    .min();
                let insert_idx = if let Some(r_ix) = next_r {
                    replayed[r_ix].start_idx
                } else if saved_to_replayed[..s_ix].iter().flatten().next().is_none() {
                    0
                } else {
                    self.items.len()
                };
                let turn_id = self.next_turn_id;
                self.next_turn_id += 1;
                insertions.push((insert_idx, s_ix, turn_id, saved.images.clone()));
            }
        }

        if insertions.is_empty() {
            return;
        }

        // Sort descending by `(insert_idx, orig_ix)` so splicing back-to-front preserves both
        // existing indices and chronological order among multiple omitted turns sharing `insert_idx`.
        insertions.sort_by_key(|a| std::cmp::Reverse((a.0, a.1)));
        for (insert_idx, _orig_ix, turn_id, mut imgs) in insertions {
            for img_item in &mut imgs {
                img_item.id = self.alloc_id();
                img_item.turn_id = turn_id;
                if img_item
                    .as_image()
                    .is_some_and(|img| img.image.is_none() && img.data.is_some())
                    && let Some(img) = img_item.as_image_mut()
                    && let Some(ref persisted) = img.data
                {
                    let (decoded, measured) =
                        decode_persisted_image(&persisted.data, &persisted.mime_type);
                    img.image = decoded;
                    if img.size.is_none() {
                        img.size = measured;
                    }
                }
            }
            self.items.splice(insert_idx..insert_idx, imgs);
        }

        self.normalize_turn_ids_monotonically();
        self.recompute_turn_boundaries();
        self.rebuild_tool_and_group_indices();
    }

    pub(super) fn normalize_turn_ids_monotonically(&mut self) {
        if self.items.is_empty() {
            self.current_turn_id = 0;
            self.next_turn_id = 1;
            return;
        }
        let already_monotonic = self.items[0].turn_id > 0
            && self
                .items
                .windows(2)
                .all(|w| w[0].turn_id > 0 && w[0].turn_id <= w[1].turn_id);
        if already_monotonic {
            let max_turn = self.items.last().map_or(0, |b| b.turn_id);
            self.next_turn_id = self.next_turn_id.max(max_turn.saturating_add(1));
            return;
        }

        let mut old_checkpoints = std::mem::take(&mut self.checkpoints);
        let mut old_timestamps = std::mem::take(&mut self.turn_timestamps);
        let mut new_turn = 0i32;
        let mut new_current_turn_id = self.current_turn_id;
        for (group_ix, group) in self
            .items
            .chunk_by_mut(|a, b| a.turn_id == b.turn_id)
            .enumerate()
        {
            new_turn = i32::try_from(group_ix + 1).unwrap_or(i32::MAX);
            let old_turn = group[0].turn_id;
            if self.current_turn_id != 0 && self.current_turn_id == old_turn {
                new_current_turn_id = new_turn;
            }
            if group[0].author == AuthorRole::User
                && let Some(cp) = old_checkpoints.remove(&old_turn)
            {
                self.checkpoints.insert(new_turn, cp);
            }
            if let Some(ts) = old_timestamps.remove(&old_turn) {
                self.turn_timestamps.insert(new_turn, ts);
            }
            for item in group {
                item.turn_id = new_turn;
                if matches!(item.payload, BlockPayload::ToolGroup { .. })
                    && let Some(children) = self.collapsed_groups.get_mut(&item.group_id)
                {
                    for child in children {
                        child.turn_id = new_turn;
                    }
                }
            }
        }
        self.current_turn_id = new_current_turn_id;
        self.next_turn_id = self.next_turn_id.max(new_turn.saturating_add(1));
    }

    pub fn upsert_edited_files_for_turn(
        &mut self,
        turn_id: i32,
        summary: crate::turn_diff::EditedFilesSummary,
    ) -> Vec<ListOp> {
        if summary.files.is_empty() {
            return self.remove_edited_files_for_turn(turn_id);
        }
        let turn_range = self.turn_slice_range(turn_id);
        if turn_range.is_empty() {
            return Vec::new();
        }
        if let Some(rel_idx) = self.items[turn_range.clone()]
            .iter()
            .rposition(|b| b.kind() == BlockKind::EditedFiles)
        {
            let existing_idx = turn_range.start + rel_idx;
            if self.items[existing_idx]
                .as_edited_files()
                .is_some_and(|existing| existing.is_reverted || existing == &summary)
            {
                return Vec::new();
            }
            if let Some(existing) = self.items[existing_idx].as_edited_files_mut() {
                *existing = summary;
            }
            self.metadata_revision = self.metadata_revision.wrapping_add(1);
            return vec![ListOp::Remeasure(existing_idx..existing_idx + 1)];
        }

        let first_ix = turn_range.start;
        let end_ix = turn_range.end;
        let insert_idx = if self.items[end_ix - 1].is_loading() {
            end_ix - 1
        } else {
            end_ix
        };

        let id = self.alloc_id();
        let item = ChatBlockItem::edited_files(id, turn_id, summary).with_turn_bounds(false, false);
        self.items.insert(insert_idx, item);
        self.shift_cached_indices_after_splice(insert_idx, 0, 1);
        self.recompute_turn_boundaries_around(first_ix..=end_ix);
        self.rebuild_tool_and_group_indices();
        self.loading_placeholder_idx = self.items.iter().rposition(ChatBlockItem::is_loading);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);

        let mut ops = Vec::new();
        if insert_idx > 0 && self.items[insert_idx - 1].turn_id == turn_id {
            ops.push(ListOp::Remeasure((insert_idx - 1)..insert_idx));
        }
        ops.push(ListOp::Splice {
            range: insert_idx..insert_idx,
            count: 1,
        });
        ops
    }

    pub fn remove_edited_files_for_turn(&mut self, turn_id: i32) -> Vec<ListOp> {
        let Some(idx) = self
            .items
            .iter()
            .position(|b| b.turn_id == turn_id && b.kind() == BlockKind::EditedFiles)
        else {
            return Vec::new();
        };
        if self.items[idx]
            .as_edited_files()
            .is_some_and(|s| s.is_reverted)
        {
            return Vec::new();
        }
        self.items.remove(idx);
        self.shift_cached_indices_after_splice(idx, 1, 0);
        let bound_start = idx.saturating_sub(1);
        let bound_end = idx.min(self.items.len().saturating_sub(1));
        if !self.items.is_empty() {
            self.recompute_turn_boundaries_around(bound_start..=bound_end);
        }
        self.rebuild_tool_and_group_indices();
        self.loading_placeholder_idx = self.items.iter().rposition(ChatBlockItem::is_loading);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);

        let mut ops = vec![ListOp::Splice {
            range: idx..idx + 1,
            count: 0,
        }];
        if idx > 0 && idx <= self.items.len() && self.items[idx - 1].turn_id == turn_id {
            ops.push(ListOp::Remeasure((idx - 1)..idx));
        }
        ops
    }

    pub fn set_edited_files_for_item(
        &mut self,
        item_id: u64,
        summary: crate::turn_diff::EditedFilesSummary,
    ) -> Vec<ListOp> {
        let Some(idx) = self
            .items
            .iter()
            .position(|b| b.id == item_id && b.kind() == BlockKind::EditedFiles)
        else {
            return Vec::new();
        };
        if self.items[idx]
            .as_edited_files()
            .is_some_and(|existing| existing == &summary)
        {
            return Vec::new();
        }
        if let Some(existing) = self.items[idx].as_edited_files_mut() {
            *existing = summary;
        }
        self.metadata_revision = self.metadata_revision.wrapping_add(1);
        vec![ListOp::Remeasure(idx..idx + 1)]
    }

    pub fn edited_files_snapshot(&self) -> Vec<SavedEditedFilesTurn> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        let mut assistant_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author;
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::Agent {
                continue;
            }
            let slice = &self.items[start..idx];
            if let Some(summary) = slice.iter().find_map(|b| b.as_edited_files().cloned()) {
                let mut text_signature = String::new();
                for b in slice {
                    if !matches!(b.kind(), BlockKind::EditedFiles | BlockKind::Loading) {
                        b.append_signature_text(&mut text_signature);
                    }
                }
                out.push(SavedEditedFilesTurn {
                    assistant_index,
                    text_signature,
                    summary,
                });
            }
            assistant_index += 1;
        }
        out
    }

    pub fn restore_edited_files(&mut self, saved: &[SavedEditedFilesTurn]) {
        if saved.is_empty() {
            return;
        }
        let mut replayed: Vec<(i32, usize, String, bool)> = Vec::new();
        let mut idx = 0usize;
        let mut assistant_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author;
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::Agent {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_card = slice.iter().any(|b| b.kind() == BlockKind::EditedFiles);
            let mut text_signature = String::new();
            for b in slice {
                if !matches!(b.kind(), BlockKind::EditedFiles | BlockKind::Loading) {
                    b.append_signature_text(&mut text_signature);
                }
            }
            replayed.push((turn_id, assistant_index, text_signature, has_card));
            assistant_index += 1;
        }
        if replayed.is_empty() {
            return;
        }

        let mut used = vec![false; replayed.len()];
        let mut to_apply: Vec<(i32, crate::turn_diff::EditedFilesSummary)> = Vec::new();
        let mut matched_saved = vec![false; saved.len()];

        // Pass 1: exact (assistant_index, text_signature)
        for (s_ix, entry) in saved.iter().enumerate() {
            if let Some((r_ix, (turn_id, _, _, has_card))) =
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, a_ix, sig, _))| {
                        !used[*r_ix]
                            && *a_ix == entry.assistant_index
                            && *sig == entry.text_signature
                    })
            {
                used[r_ix] = true;
                matched_saved[s_ix] = true;
                if !*has_card {
                    to_apply.push((*turn_id, entry.summary.clone()));
                }
            }
        }

        // Pass 2: fallback by non-empty text_signature or assistant_index
        for (s_ix, entry) in saved.iter().enumerate() {
            if matched_saved[s_ix] {
                continue;
            }
            let found = if entry.text_signature.is_empty() {
                None
            } else {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, _, sig, _))| !used[*r_ix] && *sig == entry.text_signature)
            }
            .or_else(|| {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, a_ix, _, _))| !used[*r_ix] && *a_ix == entry.assistant_index)
            });
            if let Some((r_ix, (turn_id, _, _, has_card))) = found {
                used[r_ix] = true;
                if !*has_card {
                    to_apply.push((*turn_id, entry.summary.clone()));
                }
            }
        }

        for (turn_id, summary) in to_apply {
            let _ = self.upsert_edited_files_for_turn(turn_id, summary);
        }
    }

    pub fn checkpoint_for_turn(&self, turn_id: i32) -> Option<&crate::turn_diff::TurnCheckpoint> {
        self.checkpoints.get(&turn_id)
    }

    fn user_turn_start_index(&self, turn_id: i32) -> Option<usize> {
        let idx = self.items.partition_point(|b| b.turn_id < turn_id);
        self.items
            .get(idx)
            .filter(|b| b.turn_id == turn_id && b.author == AuthorRole::User)
            .map(|_| idx)
            .or_else(|| {
                self.items
                    .iter()
                    .position(|b| b.turn_id == turn_id && b.author == AuthorRole::User)
            })
    }

    pub fn set_checkpoint_for_turn(
        &mut self,
        turn_id: i32,
        checkpoint: crate::turn_diff::TurnCheckpoint,
    ) -> Vec<ListOp> {
        let Some(idx) = self.user_turn_start_index(turn_id) else {
            return Vec::new();
        };
        self.checkpoints.insert(turn_id, checkpoint);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);
        vec![ListOp::Remeasure(idx..idx + 1)]
    }

    pub fn set_checkpoint_reverted_after_turn(
        &mut self,
        user_turn_id: i32,
        reverted: bool,
    ) -> Vec<ListOp> {
        let Some(user_idx) = self.user_turn_start_index(user_turn_id) else {
            return Vec::new();
        };
        let mut ops = Vec::new();
        let mut changed = false;
        for (idx, item) in self.items.iter_mut().enumerate().skip(user_idx + 1) {
            if item
                .as_edited_files()
                .is_some_and(|summary| summary.checkpoint_reverted != reverted)
                && let Some(summary) = item.as_edited_files_mut()
            {
                summary.checkpoint_reverted = reverted;
                ops.push(ListOp::Remeasure(idx..idx + 1));
                changed = true;
            }
        }
        if changed {
            self.metadata_revision = self.metadata_revision.wrapping_add(1);
        }
        ops
    }

    pub fn user_checkpoints_snapshot(&self) -> Vec<SavedUserCheckpoint> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        let mut user_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author;
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            if let Some(cp) = self.checkpoints.get(&turn_id).cloned() {
                let text_signature = slice
                    .iter()
                    .filter(|b| !matches!(b.kind(), BlockKind::Image | BlockKind::Files))
                    .map(|b| b.raw_text().trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                out.push(SavedUserCheckpoint {
                    user_index,
                    text_signature,
                    checkpoint: cp,
                });
            }
            user_index += 1;
        }
        out
    }

    pub fn restore_user_checkpoints(&mut self, saved: &[SavedUserCheckpoint]) {
        if saved.is_empty() {
            return;
        }
        let mut replayed: Vec<(i32, usize, String, bool)> = Vec::new();
        let mut idx = 0usize;
        let mut user_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author;
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_cp = self.checkpoints.contains_key(&turn_id);
            let text_signature = slice
                .iter()
                .filter(|b| !matches!(b.kind(), BlockKind::Image | BlockKind::Files))
                .map(|b| b.raw_text().trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
            replayed.push((turn_id, user_index, text_signature, has_cp));
            user_index += 1;
        }
        if replayed.is_empty() {
            return;
        }

        let mut used = vec![false; replayed.len()];
        let mut to_apply: Vec<(i32, crate::turn_diff::TurnCheckpoint)> = Vec::new();
        let mut matched_saved = vec![false; saved.len()];

        // Pass 1: exact (user_index, text_signature)
        for (s_ix, entry) in saved.iter().enumerate() {
            if let Some((r_ix, (turn_id, _, _, has_cp))) =
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, u_ix, sig, _))| {
                        !used[*r_ix] && *u_ix == entry.user_index && *sig == entry.text_signature
                    })
            {
                used[r_ix] = true;
                matched_saved[s_ix] = true;
                if !*has_cp {
                    to_apply.push((*turn_id, entry.checkpoint.clone()));
                }
            }
        }

        // Pass 2: fallback by non-empty text_signature or user_index
        for (s_ix, entry) in saved.iter().enumerate() {
            if matched_saved[s_ix] {
                continue;
            }
            let found = if entry.text_signature.is_empty() {
                None
            } else {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, _, sig, _))| !used[*r_ix] && *sig == entry.text_signature)
            }
            .or_else(|| {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, u_ix, _, _))| !used[*r_ix] && *u_ix == entry.user_index)
            });
            if let Some((r_ix, (turn_id, _, _, has_cp))) = found {
                used[r_ix] = true;
                if !*has_cp {
                    to_apply.push((*turn_id, entry.checkpoint.clone()));
                }
            }
        }

        for (turn_id, cp) in to_apply {
            let _ = self.set_checkpoint_for_turn(turn_id, cp);
        }
    }

    pub fn turn_timestamps_snapshot(&self) -> Vec<SavedTurnTimestamp> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        let mut user_index = 0usize;
        let mut agent_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author;
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            let author_turn_index = match author {
                AuthorRole::User => {
                    let cur = user_index;
                    user_index += 1;
                    cur
                }
                AuthorRole::Agent => {
                    let cur = agent_index;
                    agent_index += 1;
                    cur
                }
            };
            let Some(&timestamp) = self.turn_timestamps.get(&turn_id).filter(|&&ts| ts > 0) else {
                continue;
            };
            let text_signature = turn_text_signature(&self.items[start..idx]);
            out.push(SavedTurnTimestamp {
                author,
                author_turn_index,
                text_signature,
                timestamp,
            });
        }
        out
    }

    pub fn restore_turn_timestamps(&mut self, saved: &[SavedTurnTimestamp]) {
        if saved.is_empty() {
            return;
        }
        let mut replayed: Vec<(i32, AuthorRole, usize, String, bool)> = Vec::new();
        let mut idx = 0usize;
        let mut user_index = 0usize;
        let mut agent_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author;
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            let author_turn_index = match author {
                AuthorRole::User => {
                    let cur = user_index;
                    user_index += 1;
                    cur
                }
                AuthorRole::Agent => {
                    let cur = agent_index;
                    agent_index += 1;
                    cur
                }
            };
            let has_ts = self.turn_timestamps.contains_key(&turn_id);
            let text_signature = turn_text_signature(&self.items[start..idx]);
            replayed.push((turn_id, author, author_turn_index, text_signature, has_ts));
        }
        if replayed.is_empty() {
            return;
        }

        let mut used = vec![false; replayed.len()];
        let mut matched_saved = vec![false; saved.len()];

        // Pass 1: exact (author, author_turn_index, text_signature)
        for (s_ix, entry) in saved.iter().enumerate() {
            if let Some((r_ix, &(turn_id, _, _, _, has_ts))) =
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, a, a_ix, sig, _))| {
                        !used[*r_ix]
                            && *a == entry.author
                            && *a_ix == entry.author_turn_index
                            && *sig == entry.text_signature
                    })
            {
                used[r_ix] = true;
                matched_saved[s_ix] = true;
                if !has_ts {
                    self.turn_timestamps.insert(turn_id, entry.timestamp);
                }
            }
        }

        // Pass 2: fallback by non-empty text_signature or author_turn_index
        for (s_ix, entry) in saved.iter().enumerate() {
            if matched_saved[s_ix] {
                continue;
            }
            let found = if entry.text_signature.is_empty() {
                None
            } else {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, a, _, sig, _))| {
                        !used[*r_ix] && *a == entry.author && *sig == entry.text_signature
                    })
            }
            .or_else(|| {
                replayed
                    .iter()
                    .enumerate()
                    .find(|(r_ix, (_, a, a_ix, _, _))| {
                        !used[*r_ix] && *a == entry.author && *a_ix == entry.author_turn_index
                    })
            });
            if let Some((r_ix, &(turn_id, _, _, _, has_ts))) = found {
                used[r_ix] = true;
                if !has_ts {
                    self.turn_timestamps.insert(turn_id, entry.timestamp);
                }
            }
        }
    }

    pub fn tool_group_elapsed_snapshot(&self) -> Vec<(i32, u32)> {
        self.items
            .iter()
            .filter_map(|item| {
                if item.kind() == BlockKind::ToolGroup {
                    self.tool_group_display_elapsed_secs(item)
                        .map(|secs| (item.group_id, secs))
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn restore_tool_group_elapsed(&mut self, saved: &[(i32, u32)]) {
        if saved.is_empty() {
            return;
        }
        for item in &mut self.items {
            if item.kind() == BlockKind::ToolGroup
                && item.tool_group_elapsed_secs().is_none()
                && let Some(&(_, secs)) = saved.iter().find(|&&(gid, _)| gid == item.group_id)
            {
                let _ = item.set_tool_group_elapsed_secs(Some(secs));
            }
        }
    }

    pub fn expanded_state_snapshot(&self) -> (Vec<i32>, Vec<String>) {
        let mut groups = Vec::new();
        let mut tools = Vec::new();
        for item in &self.items {
            match &item.payload {
                BlockPayload::ToolGroup { .. } if item.expanded => groups.push(item.group_id),
                BlockPayload::ToolCall(tool) if item.expanded && !tool.tool_id.is_empty() => {
                    tools.push(tool.tool_id.to_string());
                }
                _ => {}
            }
        }
        for children in self.collapsed_groups.values() {
            for item in children {
                if item.expanded && !item.tool_id().is_empty() {
                    tools.push(item.tool_id().to_string());
                }
            }
        }
        (groups, tools)
    }

    pub fn restore_expanded_state(&mut self, groups: &[i32], tools: &[String]) -> Vec<ListOp> {
        let mut ops = Vec::new();
        if !groups.is_empty() {
            let mut idx = 0;
            while idx < self.items.len() {
                if self.items[idx].kind() == BlockKind::ToolGroup
                    && !self.items[idx].expanded
                    && groups.contains(&self.items[idx].group_id)
                {
                    ops.extend(self.toggle_expanded(idx));
                }
                idx += 1;
            }
        }
        if !tools.is_empty() {
            for (idx, item) in self.items.iter_mut().enumerate() {
                if let Some(tool) = item.as_tool_call()
                    && !item.expanded
                    && tools.iter().any(|id| id == tool.tool_id.as_ref())
                {
                    item.expanded = true;
                    ops.push(ListOp::Remeasure(idx..idx + 1));
                }
            }
            for children in self.collapsed_groups.values_mut() {
                for item in children.iter_mut() {
                    if tools.iter().any(|id| id == item.tool_id()) {
                        item.expanded = true;
                    }
                }
            }
        }
        ops
    }
}

fn active_in_progress_thought(tool: &super::ToolCallBlock) -> Option<(String, bool)> {
    if tool.badge == ToolBadge::Think
        && tool.status == ToolStatus::InProgress
        && tool.tool_id.starts_with("__aera_thought_")
    {
        let (_, locked) = super::acp_reducer::thought_title_from_prefix(&tool.detail);
        Some((tool.tool_id.to_string(), locked))
    } else {
        None
    }
}

fn parse_group_counts_from_title(title: &str) -> Vec<(String, usize)> {
    let inner = title
        .strip_prefix("Worked (")
        .or_else(|| title.strip_prefix("Working ("))
        .or_else(|| title.strip_prefix("worked ("))
        .or_else(|| title.strip_prefix("working ("))
        .and_then(|rest| rest.strip_suffix(')'));
    let Some(inner) = inner else {
        return Vec::new();
    };
    let mut counts = Vec::new();
    for part in inner.split(',') {
        let mut words = part.split_whitespace();
        let Some(num_str) = words.next() else {
            continue;
        };
        let Some(cat_str) = words.next() else {
            continue;
        };
        let Ok(count) = num_str.parse::<usize>() else {
            continue;
        };
        if count == 0 {
            continue;
        }
        let cat = match cat_str {
            "shell" | "shells" => "shell",
            "read" | "reads" => "read",
            "edit" | "edits" => "edit",
            "search" | "searches" => "search",
            "think" | "thinks" => "think",
            "compact" | "compacts" => "compact",
            "fetch" | "fetches" => "fetch",
            "tool" | "tools" => "tool",
            other => other,
        };
        counts.push((cat.to_string(), count));
    }
    counts
}

fn is_markdown_message_block(item: &ChatBlockItem) -> bool {
    matches!(
        item.payload,
        BlockPayload::Text { .. } | BlockPayload::Code(_) | BlockPayload::ThematicBreak
    )
}

fn push_item_markdown_source(item: &ChatBlockItem, out: &mut String) {
    match &item.payload {
        BlockPayload::Text {
            markdown,
            raw_override,
            ..
        } => {
            out.push_str(raw_override.as_deref().unwrap_or(markdown));
        }
        BlockPayload::Code(code) => {
            out.push_str("```");
            out.push_str(&code.lang);
            out.push('\n');
            out.push_str(&code.code);
            if code.fence_closed {
                if !code.code.is_empty() && !code.code.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str("```");
            }
        }
        BlockPayload::ThematicBreak => out.push_str("---"),
        _ => {}
    }
}

fn turn_text_signature(slice: &[ChatBlockItem]) -> String {
    slice
        .iter()
        .filter(|b| {
            !matches!(
                b.payload,
                BlockPayload::Image(_) | BlockPayload::Files(_) | BlockPayload::Loading
            )
        })
        .map(|b| b.raw_text().trim())
        .filter(|s| !s.is_empty())
        .take(4)
        .collect::<Vec<_>>()
        .join("\n")
}
