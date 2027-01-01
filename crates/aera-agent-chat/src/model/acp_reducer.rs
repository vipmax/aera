use super::{
    AuthorRole, BlockKind, BlockPayload, ChatBlockItem, ChatSessionModel, ContentBlock,
    ContextUsage, EditSnapshotSlot, FileAttachment, ImageBlock, ListOp, MaybeUndefined,
    PendingSnapshotOp, PersistedImage, PlanEntryStatus, PlanLine, PromptPart, SessionMessage,
    SessionMessageBlock, SessionMessageChunk, SessionNotification, SessionUpdate,
    SubagentCardBlock, TextKind, ToolBadge, ToolCallBlock, ToolCallContent, ToolCallStatus,
    ToolDiff, ToolStatus, apply_snapshot_diff, apply_tool_update_fields, encode_base64,
    extract_full_path, extract_text_from_block, extract_tool_diffs, extract_tool_file_path,
    format_tool_detail, is_image_mime, is_raster_image_uri, merge_tool_file_path,
    paths_match_loose, push_text_from_block, resolve_tool_title, split_user_markdown_blocks,
    strip_injected_system_instructions, tool_kind_group_label,
};
use crate::markdown::{ParsedBlock, ParsedBlockKind, split_markdown_blocks_tracked};

impl ChatSessionModel {
    pub fn active_streaming_turn_id(&self) -> Option<i32> {
        if !self.is_streaming {
            return None;
        }
        self.items
            .iter()
            .rev()
            .find(|item| item.author == AuthorRole::Agent)
            .map(|item| item.turn_id)
    }

    pub fn is_tool_group_active(&self, group_id: i32) -> bool {
        self.is_streaming && self.active_group_id == Some(group_id)
    }

    #[must_use]
    pub fn active_tool_group_elapsed_secs(&self, group_id: i32) -> Option<u32> {
        if !self.is_tool_group_active(group_id) {
            return None;
        }
        self.active_group_started_at
            .and_then(|started| u32::try_from(started.elapsed().as_secs()).ok())
            .filter(|&s| s > 0)
    }

    #[must_use]
    pub fn tool_group_display_elapsed_secs(&self, item: &ChatBlockItem) -> Option<u32> {
        if self.is_tool_group_active(item.group_id) {
            self.active_tool_group_elapsed_secs(item.group_id)
                .or_else(|| item.tool_group_elapsed_secs())
        } else {
            item.tool_group_elapsed_secs()
        }
    }

    fn matches_active_msg_key(&self, message_id: Option<&str>) -> bool {
        let Some(active) = self.active_msg_key.as_deref() else {
            return false;
        };
        match message_id {
            Some(id) => active == id,
            None => {
                active
                    .strip_prefix("turn-")
                    .and_then(|rest| rest.parse::<i32>().ok())
                    == Some(self.current_turn_id)
            }
        }
    }

    fn turn_any_tool_call(
        &self,
        turn_id: i32,
        mut pred: impl FnMut(&ToolCallBlock) -> bool,
    ) -> bool {
        let range = self.turn_slice_range(turn_id);
        self.items[range].iter().any(|b| match &b.payload {
            BlockPayload::ToolCall(tool) => pred(tool),
            BlockPayload::ToolGroup { .. } => self
                .collapsed_groups
                .get(&b.group_id)
                .is_some_and(|kids| kids.iter().any(|c| c.as_tool_call().is_some_and(&mut pred))),
            _ => false,
        })
    }

    pub fn turn_has_tool_calls(&self, turn_id: i32) -> bool {
        self.turn_any_tool_call(turn_id, |tool| {
            !matches!(tool.badge, ToolBadge::Think | ToolBadge::Compact)
        })
    }

    pub fn turn_has_mutating_tool_calls(&self, turn_id: i32) -> bool {
        self.turn_any_tool_call(turn_id, |tool| tool.badge.may_modify_files())
    }

    pub fn tool_may_modify_files(&self, tool_id: &str) -> bool {
        let tool = self
            .tool_index_by_id
            .get(tool_id)
            .and_then(|&idx| self.items.get(idx))
            .and_then(ChatBlockItem::as_tool_call)
            .or_else(|| {
                self.collapsed_groups
                    .values()
                    .flatten()
                    .find(|c| c.tool_id() == tool_id)
                    .and_then(ChatBlockItem::as_tool_call)
            });
        tool.is_some_and(|t| t.badge.may_modify_files())
    }

    pub fn turn_tool_diffs(&self, turn_id: i32) -> Vec<ToolDiff> {
        let range = self.turn_slice_range(turn_id);
        let mut diffs = Vec::new();
        for item in &self.items[range] {
            match &item.payload {
                BlockPayload::ToolCall(tool) => diffs.extend(tool.diffs.iter().cloned()),
                BlockPayload::ToolGroup { .. } => {
                    if let Some(children) = self.collapsed_groups.get(&item.group_id) {
                        for child in children {
                            if let Some(tool) = child.as_tool_call() {
                                diffs.extend(tool.diffs.iter().cloned());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        diffs
    }

    pub fn last_user_turn_id(&self) -> Option<i32> {
        self.items
            .iter()
            .rev()
            .find(|b| b.author == AuthorRole::User)
            .map(|b| b.turn_id)
    }

    pub fn user_turn_text(&self, turn_id: i32) -> String {
        self.items
            .iter()
            .filter(|b| {
                b.turn_id == turn_id
                    && b.author == AuthorRole::User
                    && !matches!(b.payload, BlockPayload::Image(_))
            })
            .map(|b| b.raw_text().trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn turn_copy_text(&self, turn_id: i32, role: AuthorRole) -> String {
        if role == AuthorRole::User {
            return self.user_turn_text(turn_id);
        }
        self.items
            .iter()
            .filter(|b| {
                b.turn_id == turn_id
                    && b.author == role
                    && matches!(b.payload, BlockPayload::Text { .. } | BlockPayload::Code(_))
            })
            .map(|b| b.raw_text().trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
    }

    pub fn preceding_user_turn_text(&self, turn_id: i32) -> Option<String> {
        let pos = self.items.iter().position(|b| b.turn_id == turn_id)?;
        let user_turn_id = if self.items[pos].author == AuthorRole::User {
            turn_id
        } else {
            self.items[..pos]
                .iter()
                .rev()
                .find(|b| b.author == AuthorRole::User)
                .map(|b| b.turn_id)?
        };
        let raw = self.user_turn_text(user_turn_id);
        let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
        (!collapsed.is_empty()).then_some(collapsed)
    }

    pub(super) fn recompute_turn_boundaries(&mut self) {
        let len = self.items.len();
        for i in 0..len {
            let turn_id = self.items[i].turn_id;
            let first = i == 0 || self.items[i - 1].turn_id != turn_id;
            let last = i + 1 == len || self.items[i + 1].turn_id != turn_id;
            self.items[i].is_first_in_turn = first;
            self.items[i].is_last_in_turn = last;
        }
    }

    pub(super) fn recompute_turn_boundaries_around(
        &mut self,
        range: std::ops::RangeInclusive<usize>,
    ) {
        let len = self.items.len();
        if len == 0 {
            return;
        }
        let start = range.start().saturating_sub(1);
        let end = range.end().saturating_add(1).min(len - 1);
        for i in start..=end {
            let turn_id = self.items[i].turn_id;
            let first = i == 0 || self.items[i - 1].turn_id != turn_id;
            let last = i + 1 == len || self.items[i + 1].turn_id != turn_id;
            self.items[i].is_first_in_turn = first;
            self.items[i].is_last_in_turn = last;
        }
    }

    fn push_user_text_blocks(&mut self, text: &str, ops: &mut Vec<ListOp>) {
        if text.lines().any(|l| l.trim_start().starts_with('>')) {
            for block in split_user_markdown_blocks(text) {
                let item = self.make_text_block(AuthorRole::User, block);
                self.push_block(item, ops);
            }
        } else {
            let id = self.alloc_id();
            let item = ChatBlockItem::text(
                id,
                self.current_turn_id,
                AuthorRole::User,
                TextKind::Paragraph,
                text,
                None,
            );
            self.push_block(item, ops);
        }
    }

    pub fn begin_user_and_agent_turn(&mut self, text: &str) -> (u32, Vec<ListOp>) {
        self.begin_user_parts_and_agent_turn(&[PromptPart::Text(text.to_string())])
    }

    pub fn begin_user_parts_and_agent_turn(&mut self, parts: &[PromptPart]) -> (u32, Vec<ListOp>) {
        self.stream_seq += 1;
        let seq = self.stream_seq;
        let mut ops = Vec::new();
        self.finish_active_thought(&mut ops);
        self.remove_loading_placeholders(&mut ops);
        self.begin_turn(AuthorRole::User, &mut ops);

        for part in parts {
            match part {
                PromptPart::Text(text) => self.push_user_text_blocks(text, &mut ops),
                PromptPart::Image(img) => {
                    let id = self.alloc_id();
                    let hash = Some(super::sha256_hex(&img.bytes));
                    let item = ChatBlockItem::image(
                        id,
                        self.current_turn_id,
                        AuthorRole::User,
                        ImageBlock {
                            image: Some(img.gpui_image.clone()),
                            size: Some((u32::from(img.width), u32::from(img.height))),
                            data: Some(PersistedImage {
                                data: encode_base64(&img.bytes),
                                mime_type: img.mime_type.to_string(),
                                hash,
                            }),
                            source_uri: None,
                            alt: None,
                            zoom: crate::inline_image::persisted_inline_zoom(img.zoom),
                        },
                    );
                    self.push_block(item, &mut ops);
                }
                PromptPart::File(file) => {
                    self.push_user_file_attachment(
                        FileAttachment {
                            path: file.path.to_string_lossy().into_owned(),
                            name: file.name.to_string(),
                            is_dir: file.is_dir,
                            zoom: crate::inline_image::persisted_inline_zoom(file.zoom),
                        },
                        &mut ops,
                    );
                }
            }
        }

        self.begin_turn(AuthorRole::Agent, &mut ops);
        self.is_streaming = true;
        self.status_text = "Streaming…".to_string();

        let id = self.alloc_id();
        let loading_item =
            ChatBlockItem::loading(id, self.current_turn_id).with_turn_bounds(true, true);
        let loading_idx = self.push_block(loading_item, &mut ops);
        self.loading_placeholder_idx = Some(loading_idx);
        (seq, ops)
    }

    /// Captures the active streaming cursors before an optimistic concurrent
    /// prompt resets them, so they can be restored if the server rejects the
    /// concurrent prompt.
    #[must_use]
    pub fn snapshot_streaming_cursors(&self) -> super::StreamingCursorSnapshot {
        super::StreamingCursorSnapshot {
            active_msg_key: self.active_msg_key.clone(),
            active_msg_start_idx: self.active_msg_start_idx,
            active_msg_len: self.active_msg_len,
            active_markdown_buf: self.active_markdown_buf.clone(),
            active_tail_is_open_code: self.active_tail_is_open_code,
            active_code_had_trailing_nl: self.active_code_had_trailing_nl,
            active_thought_id: self.active_thought_id.clone(),
            active_thought_msg_key: self.active_thought_msg_key.clone(),
            active_thought_buf: self.active_thought_buf.clone(),
            active_thought_title_locked: self.active_thought_title_locked,
            active_thought_group_id: self.active_thought_group_id,
            active_plan_idx: self.active_plan_idx,
            active_group_id: self.active_group_id,
            active_group_header_idx: self.active_group_header_idx,
            active_group_started_at: self.active_group_started_at,
            active_group_counts: self.active_group_counts.clone(),
        }
    }

    fn restore_streaming_cursors(&mut self, snap: super::StreamingCursorSnapshot) {
        let len = self.items.len();
        if snap
            .active_msg_start_idx
            .is_some_and(|start| start + snap.active_msg_len <= len)
        {
            self.active_msg_key = snap.active_msg_key;
            self.active_msg_start_idx = snap.active_msg_start_idx;
            self.active_msg_len = snap.active_msg_len;
            self.active_markdown_buf = snap.active_markdown_buf;
            self.active_tail_is_open_code = snap.active_tail_is_open_code;
            self.active_code_had_trailing_nl = snap.active_code_had_trailing_nl;
        }
        self.active_thought_id = snap.active_thought_id;
        self.active_thought_msg_key = snap.active_thought_msg_key;
        self.active_thought_buf = snap.active_thought_buf;
        self.active_thought_title_locked = snap.active_thought_title_locked;
        self.active_thought_group_id = snap.active_thought_group_id;
        self.active_plan_idx = snap.active_plan_idx.filter(|&ix| ix < len);
        self.active_group_id = snap.active_group_id;
        self.active_group_header_idx = snap.active_group_header_idx.filter(|&ix| ix < len);
        self.active_group_started_at = snap.active_group_started_at;
        self.active_group_counts = snap.active_group_counts;
    }

    /// Reverts an optimistic user + loading agent turn appended by a concurrent
    /// mid-stream send when the ACP server rejects the concurrent prompt while
    /// an earlier prompt is still running.
    ///
    fn rollback_loading_only_turn(
        &mut self,
        user_start: usize,
        old_len: usize,
        target_prev_turn: Option<i32>,
        prev_cursors: Option<super::StreamingCursorSnapshot>,
    ) -> Vec<ListOp> {
        self.items.truncate(user_start);
        self.loading_placeholder_idx = None;

        if let Some(cursors) = prev_cursors {
            self.restore_streaming_cursors(cursors);
        }

        if let Some(prev_turn) = target_prev_turn {
            self.current_turn_id = prev_turn;
            self.current_turn_role = self
                .items
                .iter()
                .rev()
                .find(|b| b.turn_id == prev_turn)
                .map(|b| b.author)
                .or(Some(AuthorRole::Agent));
            // If Turn 1 had only a Loading placeholder that was removed when the
            // optimistic concurrent turn began, restore it so `active_streaming_turn_id()`
            // and the visual thinking indicator stay anchored to Turn 1.
            if !self.items.iter().any(|b| b.turn_id == prev_turn) {
                let id = self.alloc_id();
                let loading_item =
                    ChatBlockItem::loading(id, prev_turn).with_turn_bounds(true, true);
                self.items.push(loading_item);
            }
        } else {
            self.current_turn_id = 0;
            self.current_turn_role = None;
        }

        let mut ops = vec![ListOp::Splice {
            range: user_start..old_len,
            count: self.items.len() - user_start,
        }];
        if !self.items.is_empty() {
            let prev_idx = user_start.checked_sub(1);
            let prev_before = prev_idx.map(|i| {
                (
                    self.items[i].is_first_in_turn,
                    self.items[i].is_last_in_turn,
                )
            });
            let bound_start = prev_idx.unwrap_or(0);
            let bound_end = self.items.len() - 1;
            self.recompute_turn_boundaries_around(bound_start..=bound_end);
            if let (Some(i), Some(before)) = (prev_idx, prev_before)
                && (
                    self.items[i].is_first_in_turn,
                    self.items[i].is_last_in_turn,
                ) != before
            {
                ops.push(ListOp::Remeasure(i..i + 1));
            }
        }
        self.rebuild_tool_and_group_indices();
        ops
    }

    fn reparent_streamed_blocks_after_rejection(
        &mut self,
        user_start: usize,
        user_end: usize,
        agent_turn_id: i32,
        target_prev_turn: Option<i32>,
    ) -> Vec<ListOp> {
        let removed = user_end - user_start;
        self.items.drain(user_start..user_end);
        self.shift_cached_indices_after_splice(user_start, removed, 0);

        let mut ops = vec![ListOp::Splice {
            range: user_start..user_end,
            count: 0,
        }];

        let restored_turn = target_prev_turn.unwrap_or(agent_turn_id);
        for item in &mut self.items[user_start..] {
            if item.turn_id == agent_turn_id {
                item.turn_id = restored_turn;
                item.content_revision = item.content_revision.wrapping_add(1);
            }
        }
        if self
            .active_msg_key
            .as_deref()
            .and_then(|key| key.strip_prefix("turn-"))
            .and_then(|rest| rest.parse::<i32>().ok())
            == Some(agent_turn_id)
        {
            self.active_msg_key = Some(format!("turn-{restored_turn}"));
        }
        self.current_turn_id = restored_turn;
        self.current_turn_role = Some(AuthorRole::Agent);
        if !self.items.is_empty() {
            let bound_start = user_start.saturating_sub(1);
            let bound_end = self.items.len() - 1;
            self.recompute_turn_boundaries_around(bound_start..=bound_end);
            ops.push(ListOp::Remeasure(bound_start..self.items.len()));
        }
        self.rebuild_tool_and_group_indices();
        ops
    }

    /// Handles both an unreplaced `Loading` placeholder and the race where Turn 1
    /// streamed additional chunks into `agent_turn_id` before rejection arrived
    /// (re-parenting those blocks back to `prev_turn_id` and preserving them).
    pub fn rollback_rejected_concurrent_turn(
        &mut self,
        user_turn_id: i32,
        agent_turn_id: i32,
        prev_turn_id: Option<i32>,
        prev_cursors: Option<super::StreamingCursorSnapshot>,
    ) -> (bool, Vec<ListOp>) {
        let old_len = self.items.len();
        if old_len == 0 {
            return (false, Vec::new());
        }

        let mut agent_start = old_len;
        while agent_start > 0 && self.items[agent_start - 1].turn_id == agent_turn_id {
            agent_start -= 1;
        }
        let user_end = agent_start;
        let mut user_start = user_end;
        while user_start > 0 && self.items[user_start - 1].turn_id == user_turn_id {
            user_start -= 1;
        }
        if user_start == user_end
            || self.items[..user_start]
                .iter()
                .any(|b| b.turn_id == user_turn_id || b.turn_id == agent_turn_id)
        {
            return (false, Vec::new());
        }

        let trailing_is_only_loading = self.items[agent_start..]
            .iter()
            .all(ChatBlockItem::is_loading);

        self.turn_timestamps.remove(&user_turn_id);
        self.turn_timestamps.remove(&agent_turn_id);
        if self.checkpoints.remove(&user_turn_id).is_some() {
            self.metadata_revision = self.metadata_revision.wrapping_add(1);
        }

        let target_prev_turn = prev_turn_id.filter(|&id| id > 0).or_else(|| {
            self.items[..user_start]
                .last()
                .map(|b| b.turn_id)
                .filter(|&id| id > 0)
        });

        let ops = if trailing_is_only_loading {
            self.rollback_loading_only_turn(user_start, old_len, target_prev_turn, prev_cursors)
        } else {
            self.reparent_streamed_blocks_after_rejection(
                user_start,
                user_end,
                agent_turn_id,
                target_prev_turn,
            )
        };

        self.is_streaming = true;
        self.status_text = "Streaming…".to_string();
        (true, ops)
    }

    pub fn toggle_expanded(&mut self, idx: usize) -> Vec<ListOp> {
        let Some(mut item) = self.items.get(idx).cloned() else {
            return Vec::new();
        };

        if item.kind() == BlockKind::ToolGroup {
            let gid = item.group_id;
            if item.expanded {
                let mut children = Vec::new();
                let mut remove_end = idx + 1;
                while remove_end < self.items.len() {
                    let next = &self.items[remove_end];
                    if next.kind() == BlockKind::ToolCall && next.group_id == gid {
                        remove_end += 1;
                    } else {
                        break;
                    }
                }
                let removed_count = remove_end - (idx + 1);
                let mut last_was_last_in_turn = false;
                if removed_count > 0 {
                    children.extend(self.items.drain((idx + 1)..remove_end));
                    self.shift_cached_indices_after_splice(idx + 1, removed_count, 0);
                    if let Some(last) = children.last() {
                        last_was_last_in_turn = last.is_last_in_turn;
                    }
                }
                item.expanded = false;
                if last_was_last_in_turn {
                    item.is_last_in_turn = true;
                }
                self.items[idx] = item;
                self.collapsed_groups.insert(gid, children);
                self.rebuild_tool_and_group_indices();
                return vec![
                    ListOp::Splice {
                        range: (idx + 1)..remove_end,
                        count: 0,
                    },
                    ListOp::Remeasure(idx..idx + 1),
                ];
            }
            item.expanded = true;
            let item_turn_id = item.turn_id;
            let header_was_last = item.is_last_in_turn;
            if header_was_last {
                item.is_last_in_turn = false;
            }
            self.items[idx] = item;
            let mut inserted_count = 0;
            if let Some(mut children) = self.collapsed_groups.remove(&gid) {
                let len = children.len();
                for (offset, child) in children.iter_mut().enumerate() {
                    child.turn_id = item_turn_id;
                    child.is_first_in_turn = false;
                    child.is_last_in_turn = header_was_last && (offset + 1 == len);
                }
                inserted_count = len;
                self.items.splice((idx + 1)..=idx, children);
                self.shift_cached_indices_after_splice(idx + 1, 0, inserted_count);
            }
            self.rebuild_tool_and_group_indices();
            return vec![
                ListOp::Splice {
                    range: (idx + 1)..(idx + 1),
                    count: inserted_count,
                },
                ListOp::Remeasure(idx..idx + 1),
            ];
        }

        item.expanded = !item.expanded;
        self.items[idx] = item;
        vec![ListOp::Remeasure(idx..idx + 1)]
    }

    pub fn next_turn_start_index(&self, turn_id: i32) -> Option<usize> {
        // `items` are appended monotonically by `turn_id`, so binary search is O(log N).
        let idx = self.items.partition_point(|b| b.turn_id <= turn_id);
        self.items
            .get(idx)
            .filter(|b| b.is_first_in_turn)
            .map(|_| idx)
    }

    pub fn turn_first_index(&self, turn_id: i32) -> Option<usize> {
        let idx = self.items.partition_point(|b| b.turn_id < turn_id);
        self.items
            .get(idx)
            .filter(|b| b.turn_id == turn_id && b.is_first_in_turn)
            .map(|_| idx)
    }

    pub(super) fn clear_active_tool_group(&mut self, ops: Option<&mut Vec<ListOp>>) {
        if let Some(started) = self.active_group_started_at.take()
            && let Some(header_idx) = self.active_group_header_idx
            && let Some(secs) = u32::try_from(started.elapsed().as_secs())
                .ok()
                .filter(|&s| s > 0)
            && let Some(header) = self.items.get_mut(header_idx)
            && header.set_tool_group_elapsed_secs(Some(secs))
            && let Some(ops) = ops
        {
            ops.push(ListOp::Remeasure(header_idx..header_idx + 1));
        }
        self.active_group_id = None;
        self.active_group_header_idx = None;
        self.active_group_started_at = None;
        self.active_group_counts.clear();
    }

    pub(super) fn reset_active_message_state(&mut self) {
        self.active_msg_key = None;
        self.active_msg_start_idx = None;
        self.active_msg_len = 0;
        self.active_markdown_buf.clear();
        self.active_tail_is_open_code = false;
        self.active_code_had_trailing_nl = false;
    }

    fn trim_thought_detail_end(tool: &mut ToolCallBlock) -> bool {
        let trimmed_len = tool.detail.trim_end().len();
        if trimmed_len == tool.detail.len() {
            false
        } else {
            tool.detail.truncate(trimmed_len);
            tool.body_blob = None;
            tool.bump_revision();
            true
        }
    }

    fn find_collapsed_tool_location(
        collapsed_groups: &std::collections::HashMap<i32, Vec<ChatBlockItem>>,
        hint_group_id: Option<i32>,
        tool_id: &str,
    ) -> Option<(i32, usize)> {
        hint_group_id
            .and_then(|gid| {
                collapsed_groups
                    .get(&gid)?
                    .iter()
                    .rposition(|c| c.tool_id() == tool_id)
                    .map(|ix| (gid, ix))
            })
            .or_else(|| {
                collapsed_groups.iter().find_map(|(&gid, children)| {
                    children
                        .iter()
                        .rposition(|c| c.tool_id() == tool_id)
                        .map(|ix| (gid, ix))
                })
            })
    }

    pub(super) fn finish_active_thought(&mut self, ops: &mut Vec<ListOp>) {
        let Some(thought_id) = self.active_thought_id.take() else {
            self.active_thought_msg_key = None;
            self.active_thought_buf.clear();
            self.active_thought_title_locked = false;
            self.active_thought_group_id = None;
            return;
        };
        let hint_gid = self.active_thought_group_id.take();
        self.active_thought_msg_key = None;
        self.active_thought_buf.clear();
        self.active_thought_title_locked = false;

        if let Some(&idx) = self.tool_index_by_id.get(&thought_id)
            && let Some(item) = self.items.get_mut(idx)
            && let Some(tool) = item.as_tool_call()
        {
            let needs_update = tool.status != ToolStatus::Completed
                || tool.detail.trim_end().len() != tool.detail.len();
            if needs_update && let Some(tool) = item.as_tool_call_mut() {
                Self::trim_thought_detail_end(tool);
                tool.status = ToolStatus::Completed;
                ops.push(ListOp::Remeasure(idx..idx + 1));
            }
            return;
        }
        if let Some((gid, child_ix)) =
            Self::find_collapsed_tool_location(&self.collapsed_groups, hint_gid, &thought_id)
            && let Some(child) = self
                .collapsed_groups
                .get_mut(&gid)
                .and_then(|children| children.get_mut(child_ix))
            && child.as_tool_call().is_some_and(|tool| {
                tool.status != ToolStatus::Completed
                    || tool.detail.trim_end().len() != tool.detail.len()
            })
            && let Some(tool) = child.as_tool_call_mut()
        {
            Self::trim_thought_detail_end(tool);
            tool.status = ToolStatus::Completed;
        }
    }

    pub(super) fn push_item_into_active_tool_group(
        &mut self,
        cat: &str,
        mut new_item: ChatBlockItem,
        ops: &mut Vec<ListOp>,
    ) {
        let tool_id = new_item.tool_id().to_string();
        if let Some(gid) = self.active_group_id {
            new_item.group_id = gid;
            self.bump_group_count(cat);
            let updated_title = self.format_group_title();

            if let Some(header_idx) = self.active_group_header_idx
                && let Some(header) = self.items.get_mut(header_idx)
                && let Some(title) = header.as_tool_group_title_mut()
            {
                *title = updated_title.into_boxed_str();
                ops.push(ListOp::Remeasure(header_idx..header_idx + 1));
            }

            if let Some(collapsed) = self.collapsed_groups.get_mut(&gid) {
                collapsed.push(new_item);
            } else {
                let idx = self.push_block(new_item, ops);
                self.tool_index_by_id.insert(tool_id, idx);
            }
        } else {
            let gid = self.next_group_id;
            self.next_group_id += 1;
            self.active_group_id = Some(gid);
            self.active_group_started_at = (!self.is_replaying).then(std::time::Instant::now);
            self.active_group_counts.clear();
            self.bump_group_count(cat);
            let group_title = self.format_group_title();

            let header_id = self.alloc_id();
            let header =
                ChatBlockItem::tool_group(header_id, self.current_turn_id, gid, group_title)
                    .with_turn_bounds(false, false);
            let header_idx = self.push_block(header, ops);
            self.active_group_header_idx = Some(header_idx);

            new_item.group_id = gid;
            self.collapsed_groups.insert(gid, vec![new_item]);
        }
    }

    #[must_use]
    pub fn has_loading_placeholder(&self) -> bool {
        self.loading_placeholder_idx
            .and_then(|idx| self.items.get(idx))
            .is_some_and(ChatBlockItem::is_loading)
    }

    pub fn remove_loading_placeholders(&mut self, ops: &mut Vec<ListOp>) -> bool {
        self.loading_placeholder_idx = None;
        let mut removed = false;
        while let Some(loading_idx) = self.items.iter().rposition(ChatBlockItem::is_loading) {
            self.items.remove(loading_idx);
            self.shift_cached_indices_after_splice(loading_idx, 1, 0);
            removed = true;
            ops.push(ListOp::Splice {
                range: loading_idx..loading_idx + 1,
                count: 0,
            });
            if !self.items.is_empty() {
                let prev_idx = loading_idx.checked_sub(1);
                let next_idx = (loading_idx < self.items.len()).then_some(loading_idx);
                let prev_before = prev_idx.map(|i| {
                    (
                        self.items[i].is_first_in_turn,
                        self.items[i].is_last_in_turn,
                    )
                });
                let next_before = next_idx.map(|i| {
                    (
                        self.items[i].is_first_in_turn,
                        self.items[i].is_last_in_turn,
                    )
                });

                let bound_start = prev_idx.unwrap_or(0);
                let bound_end = next_idx.unwrap_or(self.items.len() - 1);
                self.recompute_turn_boundaries_around(bound_start..=bound_end);

                if let (Some(i), Some(before)) = (prev_idx, prev_before)
                    && (
                        self.items[i].is_first_in_turn,
                        self.items[i].is_last_in_turn,
                    ) != before
                {
                    ops.push(ListOp::Remeasure(i..i + 1));
                }
                if let (Some(i), Some(before)) = (next_idx, next_before)
                    && (
                        self.items[i].is_first_in_turn,
                        self.items[i].is_last_in_turn,
                    ) != before
                {
                    ops.push(ListOp::Remeasure(i..i + 1));
                }
            }
        }
        if removed {
            self.rebuild_tool_and_group_indices();
        }
        removed
    }

    pub fn clear_loading_placeholders(&mut self) -> Vec<ListOp> {
        let mut ops = Vec::new();
        self.remove_loading_placeholders(&mut ops);
        ops
    }

    pub fn finish_acp_turn(&mut self, status_text: impl Into<String>) -> Vec<ListOp> {
        self.finish_acp_turn_inner(status_text, false)
    }

    /// Ends the active streaming state while optionally keeping an unreplaced
    /// `BlockPayload::Loading` row in place so an imminent trailing cancellation
    /// chunk can replace it in-place (`Remeasure`) without a two-step scroll bounce.
    pub fn finish_acp_turn_preserving_loading(
        &mut self,
        status_text: impl Into<String>,
    ) -> Vec<ListOp> {
        self.finish_acp_turn_inner(status_text, true)
    }

    fn finish_acp_turn_inner(
        &mut self,
        status_text: impl Into<String>,
        preserve_loading: bool,
    ) -> Vec<ListOp> {
        let mut ops = Vec::new();
        self.finish_active_thought(&mut ops);
        if !preserve_loading {
            self.remove_loading_placeholders(&mut ops);
        }
        self.is_streaming = false;
        self.status_text = status_text.into();
        self.reset_turn_streaming_state_inner(preserve_loading, Some(&mut ops));
        ops
    }

    pub(super) fn reset_turn_streaming_state(&mut self) {
        self.reset_turn_streaming_state_inner(false, None);
    }

    fn reset_turn_streaming_state_inner(
        &mut self,
        preserve_loading: bool,
        ops: Option<&mut Vec<ListOp>>,
    ) {
        self.reset_active_message_state();
        self.active_thought_id = None;
        self.active_thought_msg_key = None;
        self.active_thought_buf.clear();
        self.active_thought_title_locked = false;
        self.active_thought_group_id = None;
        self.active_plan_idx = None;
        if !preserve_loading {
            self.loading_placeholder_idx = None;
        }
        self.clear_active_tool_group(ops);
    }

    pub(super) fn begin_turn(&mut self, role: AuthorRole, ops: &mut Vec<ListOp>) {
        if self.current_turn_id == 0 || self.current_turn_role != Some(role) {
            if self.has_loading_placeholder() {
                self.remove_loading_placeholders(ops);
            }
            self.current_turn_id = self.next_turn_id;
            self.next_turn_id += 1;
            self.current_turn_role = Some(role);
            self.reset_turn_streaming_state_inner(false, Some(ops));
        }
    }

    pub(super) fn push_block(&mut self, mut item: ChatBlockItem, ops: &mut Vec<ListOp>) -> usize {
        if !item.is_loading() {
            if !self.is_replaying {
                self.turn_timestamps
                    .entry(item.turn_id)
                    .or_insert_with(super::unix_now_secs);
            }
            let loading_idx = self
                .loading_placeholder_idx
                .take()
                .filter(|&idx| {
                    self.items
                        .get(idx)
                        .is_some_and(|b| b.is_loading() && b.turn_id == item.turn_id)
                })
                .or_else(|| {
                    self.items
                        .iter()
                        .rposition(|b| b.is_loading() && b.turn_id == item.turn_id)
                });
            if let Some(loading_idx) = loading_idx {
                let is_edited_files = item.kind() == BlockKind::EditedFiles;
                item.is_first_in_turn = true;
                item.is_last_in_turn = true;
                self.items[loading_idx] = item;
                if !is_edited_files
                    && loading_idx > 0
                    && self.items[loading_idx - 1].turn_id == self.items[loading_idx].turn_id
                    && self.items[loading_idx - 1].kind() == BlockKind::EditedFiles
                {
                    let card_idx = loading_idx - 1;
                    self.items.swap(card_idx, loading_idx);
                    self.recompute_turn_boundaries_around(card_idx..=loading_idx);
                    // Only `EditedFiles` moved to `loading_idx`; it has no `tool_id`, and no
                    // indices `< card_idx` shifted.
                    let tid = self.items[card_idx].tool_id();
                    if !tid.is_empty() {
                        self.tool_index_by_id.insert(tid.to_string(), card_idx);
                    }
                    ops.push(ListOp::Remeasure(card_idx..loading_idx + 1));
                    return card_idx;
                }
                self.recompute_turn_boundaries_around(loading_idx..=loading_idx);
                ops.push(ListOp::Remeasure(loading_idx..loading_idx + 1));
                return loading_idx;
            }
        }

        let turn_id = item.turn_id;
        let has_turn_items = self
            .items
            .last()
            .is_some_and(|prev| prev.turn_id == turn_id);

        // Keep an EditedFiles card pinned at the tail of its turn if more blocks stream in.
        if item.kind() != BlockKind::EditedFiles
            && has_turn_items
            && self.items.last().is_some_and(|prev| {
                prev.turn_id == turn_id && prev.kind() == BlockKind::EditedFiles
            })
        {
            let card_idx = self.items.len() - 1;
            item.is_first_in_turn = false;
            item.is_last_in_turn = false;
            let tid = (!item.tool_id().is_empty()).then(|| item.tool_id().to_string());
            self.items.insert(card_idx, item);
            self.shift_cached_indices_after_splice(card_idx, 0, 1);
            self.recompute_turn_boundaries_around(card_idx..=(card_idx + 1));
            // Only the trailing `EditedFiles` card shifted from `card_idx` to `card_idx + 1`;
            // it has no `tool_id` and no earlier tool/group indices moved.
            if let Some(tid) = tid {
                self.tool_index_by_id.insert(tid, card_idx);
            }
            ops.push(ListOp::Splice {
                range: card_idx..card_idx,
                count: 1,
            });
            return card_idx;
        }

        item.is_first_in_turn = !has_turn_items;
        item.is_last_in_turn = true;

        if has_turn_items {
            let prev_idx = self.items.len() - 1;
            if let Some(prev) = self.items.get_mut(prev_idx)
                && prev.is_last_in_turn
            {
                prev.is_last_in_turn = false;
                ops.push(ListOp::Remeasure(prev_idx..prev_idx + 1));
            }
        }

        let idx = self.items.len();
        self.items.push(item);
        ops.push(ListOp::Splice {
            range: idx..idx,
            count: 1,
        });
        idx
    }

    pub fn apply_fs_write(
        &mut self,
        path: &str,
        old_text: Option<String>,
        new_text: String,
    ) -> Vec<ListOp> {
        let mut ops = Vec::new();
        let diff = ToolDiff::new(path, old_text.clone(), new_text.clone());
        let matches_edit_target = |item: &ChatBlockItem| {
            item.as_tool_call().is_some_and(|tool| {
                tool.badge == ToolBadge::Edit
                    && tool.diffs.is_empty()
                    && paths_match_loose(&tool.title, path)
            })
        };

        // Fast path 1: check active turn items first (typically a handful of blocks).
        let cur_range = self.turn_slice_range(self.current_turn_id);
        for offset in (0..cur_range.len()).rev() {
            let idx = cur_range.start + offset;
            if matches_edit_target(&self.items[idx])
                && let Some(tool) = self.items[idx].as_tool_call_mut()
            {
                self.pending_edit_snapshots.remove(tool.tool_id.as_ref());
                tool.diffs = vec![diff];
                tool.body_blob = None;
                tool.bump_revision();
                ops.push(ListOp::Remeasure(idx..idx + 1));
                return ops;
            }
        }

        // Fast path 2: check active collapsed group before scanning older history.
        if let Some(gid) = self.active_group_id
            && let Some(children) = self.collapsed_groups.get_mut(&gid)
        {
            for item in children.iter_mut().rev() {
                if matches_edit_target(item)
                    && let Some(tool) = item.as_tool_call_mut()
                {
                    self.pending_edit_snapshots.remove(tool.tool_id.as_ref());
                    tool.diffs = vec![diff];
                    tool.body_blob = None;
                    tool.bump_revision();
                    return ops;
                }
            }
        }

        for idx in (0..cur_range.start).rev() {
            if matches_edit_target(&self.items[idx])
                && let Some(tool) = self.items[idx].as_tool_call_mut()
            {
                self.pending_edit_snapshots.remove(tool.tool_id.as_ref());
                tool.diffs = vec![diff];
                tool.body_blob = None;
                tool.bump_revision();
                ops.push(ListOp::Remeasure(idx..idx + 1));
                return ops;
            }
        }
        for (&gid, children) in &mut self.collapsed_groups {
            if self.active_group_id == Some(gid) {
                continue;
            }
            for item in children.iter_mut().rev() {
                if matches_edit_target(item)
                    && let Some(tool) = item.as_tool_call_mut()
                {
                    self.pending_edit_snapshots.remove(tool.tool_id.as_ref());
                    tool.diffs = vec![diff];
                    tool.body_blob = None;
                    tool.bump_revision();
                    return ops;
                }
            }
        }

        self.pending_fs_writes
            .push((path.to_string(), old_text, new_text));
        ops
    }

    /// Drains any deferred file snapshot reads scheduled during notification reduction.
    pub fn take_pending_snapshot_ops(&mut self) -> Vec<PendingSnapshotOp> {
        std::mem::take(&mut self.pending_snapshot_ops)
    }

    fn commit_snapshot_diff(
        &mut self,
        tool_id: &str,
        path: &std::path::Path,
        old_text: Option<String>,
        new_text: String,
    ) -> Vec<ListOp> {
        let mut ops = Vec::new();
        if old_text.as_deref() == Some(new_text.as_str()) {
            return ops;
        }
        if let Some(&idx) = self.tool_index_by_id.get(tool_id)
            && let Some(item) = self.items.get_mut(idx)
            && item.as_tool_call().is_some_and(|t| t.diffs.is_empty())
            && apply_snapshot_diff(item, path, old_text.clone(), new_text.clone())
        {
            ops.push(ListOp::Remeasure(idx..idx + 1));
            return ops;
        }
        if let Some(item) = self
            .collapsed_groups
            .values_mut()
            .find_map(|children| children.iter_mut().find(|c| c.tool_id() == tool_id))
            && item.as_tool_call().is_some_and(|t| t.diffs.is_empty())
        {
            apply_snapshot_diff(item, path, old_text, new_text);
        }
        ops
    }

    /// Completes a background pre-edit file read for `tool_id`.
    pub fn apply_snapshot_before(&mut self, tool_id: &str, before: Option<String>) -> Vec<ListOp> {
        let Some(slot) = self.pending_edit_snapshots.remove(tool_id) else {
            return Vec::new();
        };
        match slot {
            EditSnapshotSlot::LoadingBefore {
                path,
                pending_after: Some(after),
            } => self.commit_snapshot_diff(tool_id, &path, before, after),
            EditSnapshotSlot::LoadingBefore {
                path,
                pending_after: None,
            } => {
                self.pending_edit_snapshots.insert(
                    tool_id.to_string(),
                    EditSnapshotSlot::ReadyBefore { path, before },
                );
                Vec::new()
            }
            other @ EditSnapshotSlot::ReadyBefore { .. } => {
                self.pending_edit_snapshots
                    .insert(tool_id.to_string(), other);
                Vec::new()
            }
        }
    }

    /// Completes a background post-edit file read for `tool_id`.
    pub fn apply_snapshot_after(&mut self, tool_id: &str, after: Option<String>) -> Vec<ListOp> {
        let Some(after) = after else {
            self.pending_edit_snapshots.remove(tool_id);
            return Vec::new();
        };
        match self.pending_edit_snapshots.get_mut(tool_id) {
            Some(EditSnapshotSlot::LoadingBefore { pending_after, .. }) => {
                *pending_after = Some(after);
                Vec::new()
            }
            Some(EditSnapshotSlot::ReadyBefore { .. }) => {
                if let Some(EditSnapshotSlot::ReadyBefore { path, before }) =
                    self.pending_edit_snapshots.remove(tool_id)
                {
                    self.commit_snapshot_diff(tool_id, &path, before, after)
                } else {
                    Vec::new()
                }
            }
            None => Vec::new(),
        }
    }

    fn finalize_tool_snapshot_on_update(
        &mut self,
        tool_id: &str,
        diffs_empty: bool,
        completed: bool,
    ) {
        if !completed {
            return;
        }
        if diffs_empty && let Some(slot) = self.pending_edit_snapshots.get(tool_id) {
            self.pending_snapshot_ops
                .push(PendingSnapshotOp::CaptureAfter {
                    tool_id: tool_id.to_string(),
                    path: slot.path().to_path_buf(),
                });
        } else {
            self.pending_edit_snapshots.remove(tool_id);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_duplicate_tool_call_update(
        &mut self,
        tool_id: &str,
        status: ToolStatus,
        resolved_title: &str,
        file_path: Option<&str>,
        detail: &str,
        tool_diffs: &[ToolDiff],
        ops: &mut Vec<ListOp>,
    ) -> bool {
        let completed = status == ToolStatus::Completed;
        let update_item = |item: &mut ChatBlockItem| {
            let Some(tool) = item.as_tool_call_mut() else {
                return false;
            };
            tool.status = status;
            if !resolved_title.is_empty() {
                tool.title = resolved_title.into();
            }
            merge_tool_file_path(&mut tool.file_path, file_path.map(str::to_string));
            if !detail.is_empty() {
                tool.detail = detail.to_string();
                tool.body_blob = None;
            }
            if tool.diffs.is_empty() && !tool_diffs.is_empty() {
                tool.diffs = tool_diffs.to_vec();
                tool.body_blob = None;
            }
            tool.bump_revision();
            true
        };

        if let Some(&idx) = self.tool_index_by_id.get(tool_id)
            && let Some(item) = self.items.get_mut(idx)
            && update_item(item)
        {
            let diffs_empty = item.as_tool_call().is_some_and(|t| t.diffs.is_empty());
            self.finalize_tool_snapshot_on_update(tool_id, diffs_empty, completed);
            ops.push(ListOp::Remeasure(idx..idx + 1));
            return true;
        }

        let mut matched_diffs_empty: Option<bool> = None;
        for children in self.collapsed_groups.values_mut() {
            if let Some(item) = children.iter_mut().find(|c| c.tool_id() == tool_id)
                && update_item(item)
            {
                matched_diffs_empty = Some(item.as_tool_call().is_some_and(|t| t.diffs.is_empty()));
                break;
            }
        }
        if let Some(diffs_empty) = matched_diffs_empty {
            self.finalize_tool_snapshot_on_update(tool_id, diffs_empty, completed);
            return true;
        }
        false
    }

    fn prepare_turn_for_image(&mut self, role: AuthorRole, ops: &mut Vec<ListOp>) {
        self.finish_active_thought(ops);
        self.begin_turn(role, ops);
        self.clear_active_tool_group(Some(ops));
        if role == AuthorRole::Agent {
            self.reset_active_message_state();
        }
    }

    fn try_push_content_block_image(
        &mut self,
        role: AuthorRole,
        block: &ContentBlock,
        ops: &mut Vec<ListOp>,
    ) -> bool {
        use agent_client_protocol::v1::schema::EmbeddedResourceResource;

        match block {
            ContentBlock::Image(img) => {
                if !img.data.trim().is_empty() {
                    self.prepare_turn_for_image(role, ops);
                    let item = self.make_image_block(role, &img.data, &img.mime_type);
                    self.push_block(item, ops);
                } else if let Some(uri) =
                    img.uri.as_deref().map(str::trim).filter(|u| !u.is_empty())
                {
                    self.prepare_turn_for_image(role, ops);
                    let item = self.make_uri_image_block(role, uri, None);
                    self.push_block(item, ops);
                }
                true
            }
            ContentBlock::Resource(res) => match &res.resource {
                EmbeddedResourceResource::BlobResourceContents(blob)
                    if blob.mime_type.as_deref().is_some_and(is_image_mime)
                        || is_raster_image_uri(&blob.uri) =>
                {
                    if !blob.blob.trim().is_empty() {
                        self.prepare_turn_for_image(role, ops);
                        let item = self.make_image_block(
                            role,
                            &blob.blob,
                            blob.mime_type.as_deref().unwrap_or(""),
                        );
                        self.push_block(item, ops);
                    } else if !blob.uri.trim().is_empty() {
                        self.prepare_turn_for_image(role, ops);
                        let item = self.make_uri_image_block(role, &blob.uri, None);
                        self.push_block(item, ops);
                    }
                    true
                }
                _ => false,
            },
            ContentBlock::ResourceLink(link)
                if link.mime_type.as_deref().is_some_and(is_image_mime)
                    || is_raster_image_uri(&link.uri) =>
            {
                if !link.uri.trim().is_empty() {
                    self.prepare_turn_for_image(role, ops);
                    let item = self.make_uri_image_block(role, &link.uri, Some(&link.name));
                    self.push_block(item, ops);
                }
                true
            }
            _ => false,
        }
    }

    fn push_user_file_attachment(&mut self, attachment: FileAttachment, ops: &mut Vec<ListOp>) {
        if let Some(last) = self.items.last_mut()
            && last.turn_id == self.current_turn_id
            && last.author == AuthorRole::User
            && let Some(files) = last.as_files_mut()
        {
            files.files.push(attachment);
            let idx = self.items.len() - 1;
            ops.push(ListOp::Remeasure(idx..idx + 1));
            return;
        }
        let id = self.alloc_id();
        let item =
            ChatBlockItem::files(id, self.current_turn_id, AuthorRole::User, vec![attachment]);
        self.push_block(item, ops);
    }

    fn try_push_user_content_block_file(
        &mut self,
        block: &ContentBlock,
        ops: &mut Vec<ListOp>,
    ) -> bool {
        use agent_client_protocol::v1::schema::EmbeddedResourceResource;

        let attachment = match block {
            ContentBlock::Resource(res) => match &res.resource {
                EmbeddedResourceResource::TextResourceContents(tc) => {
                    let Some((path, is_dir)) = crate::inline_file::path_from_file_uri(&tc.uri)
                    else {
                        return false;
                    };
                    let name = crate::inline_file::display_name_for_path(&path).to_string();
                    FileAttachment {
                        path: path.to_string_lossy().into_owned(),
                        name,
                        is_dir,
                        zoom: None,
                    }
                }
                _ => return false,
            },
            ContentBlock::ResourceLink(link) => {
                let Some((path, is_dir)) = crate::inline_file::path_from_file_uri(&link.uri) else {
                    return false;
                };
                let name = if link.name.trim().is_empty() {
                    crate::inline_file::display_name_for_path(&path).to_string()
                } else {
                    link.name.clone()
                };
                FileAttachment {
                    path: path.to_string_lossy().into_owned(),
                    name,
                    is_dir,
                    zoom: None,
                }
            }
            _ => return false,
        };

        self.finish_active_thought(ops);
        self.begin_turn(AuthorRole::User, ops);
        self.clear_active_tool_group(Some(ops));
        self.push_user_file_attachment(attachment, ops);
        true
    }

    pub fn apply_acp_notification(&mut self, notif: SessionNotification) -> Vec<ListOp> {
        let mut ops = Vec::new();
        let notif_session_id = notif.session_id;
        match notif.update {
            SessionUpdate::UserMessageChunk(chunk) => {
                if self.try_push_content_block_image(AuthorRole::User, &chunk.content, &mut ops) {
                    return ops;
                }
                if self.try_push_user_content_block_file(&chunk.content, &mut ops) {
                    return ops;
                }
                let raw = extract_text_from_block(&chunk.content);
                let text = strip_injected_system_instructions(&raw);
                if text.trim().is_empty() {
                    return ops;
                }
                self.finish_active_thought(&mut ops);
                self.begin_turn(AuthorRole::User, &mut ops);
                self.clear_active_tool_group(Some(&mut ops));
                self.push_user_text_blocks(&text, &mut ops);
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                self.begin_turn(AuthorRole::Agent, &mut ops);
                self.reset_active_message_state();

                let next_msg_key = chunk.message_id.as_ref().map(|id| id.0.to_string());
                if let (Some(prev), Some(next)) = (
                    self.active_thought_msg_key.as_deref(),
                    next_msg_key.as_deref(),
                ) && prev != next
                {
                    self.finish_active_thought(&mut ops);
                }
                if self.active_thought_msg_key.is_none() {
                    self.active_thought_msg_key = next_msg_key;
                }

                if let Some(thought_id) = self.active_thought_id.clone() {
                    if !content_block_has_text(&chunk.content) {
                        return ops;
                    }
                    let mut append_chunk = |tool: &mut ToolCallBlock| {
                        let prev_len = tool.detail.len();
                        push_text_from_block(&chunk.content, &mut tool.detail);
                        if tool.detail.len() == prev_len {
                            return false;
                        }
                        if !self.active_thought_title_locked {
                            let (title, locked) = thought_title_from_prefix(&tool.detail);
                            tool.title = title.into_boxed_str();
                            self.active_thought_title_locked = locked;
                        }
                        tool.body_blob = None;
                        tool.bump_revision();
                        true
                    };

                    if let Some(&idx) = self.tool_index_by_id.get(&thought_id)
                        && let Some(item) = self.items.get_mut(idx)
                        && let Some(tool) = item.as_tool_call_mut()
                    {
                        if append_chunk(tool) {
                            ops.push(ListOp::Remeasure(idx..idx + 1));
                        }
                    } else if let Some((gid, child_ix)) = Self::find_collapsed_tool_location(
                        &self.collapsed_groups,
                        self.active_thought_group_id,
                        &thought_id,
                    ) && let Some(tool) = self
                        .collapsed_groups
                        .get_mut(&gid)
                        .and_then(|children| children.get_mut(child_ix))
                        .and_then(ChatBlockItem::as_tool_call_mut)
                    {
                        append_chunk(tool);
                    }
                } else {
                    push_text_from_block(&chunk.content, &mut self.active_thought_buf);
                    let trimmed_start = self.active_thought_buf.trim_start();
                    if trimmed_start.is_empty() {
                        return ops;
                    }
                    let detail = trimmed_start.to_string();
                    self.active_thought_buf.clear();
                    let (title, locked) = thought_title_from_prefix(&detail);
                    self.active_thought_title_locked = locked;

                    self.next_thought_seq += 1;
                    let thought_id = format!("__aera_thought_{}", self.next_thought_seq);
                    let id = self.alloc_id();
                    let new_item = ChatBlockItem::tool_call(
                        id,
                        self.current_turn_id,
                        ToolCallBlock {
                            tool_id: thought_id.clone().into_boxed_str(),
                            badge: ToolBadge::Think,
                            status: ToolStatus::InProgress,
                            title: title.into_boxed_str(),
                            file_path: None,
                            detail,
                            diffs: Vec::new(),
                            body_blob: None,
                            content_revision: 0,
                        },
                    );
                    self.push_item_into_active_tool_group("think", new_item, &mut ops);
                    self.active_thought_group_id = self.active_group_id;
                    self.active_thought_id = Some(thought_id);
                }
            }
            SessionUpdate::AgentMessageChunk(chunk) => {
                if self.try_push_content_block_image(AuthorRole::Agent, &chunk.content, &mut ops) {
                    return ops;
                }
                if !content_block_has_text(&chunk.content) {
                    return ops;
                }
                let msg_id: Option<&str> = chunk.message_id.as_ref().map(|id| id.0.as_ref());
                let continuing_active_msg = self.current_turn_role == Some(AuthorRole::Agent)
                    && self.active_msg_start_idx.is_some()
                    && self.matches_active_msg_key(msg_id);
                if !continuing_active_msg && !content_block_has_non_whitespace(&chunk.content) {
                    return ops;
                }

                self.finish_active_thought(&mut ops);
                self.begin_turn(AuthorRole::Agent, &mut ops);
                self.clear_active_tool_group(Some(&mut ops));

                if !self.matches_active_msg_key(msg_id) {
                    self.reset_active_message_state();
                    let msg_key = msg_id
                        .map_or_else(|| format!("turn-{}", self.current_turn_id), str::to_string);
                    self.active_msg_key = Some(msg_key);
                }

                let prev_buf_len = self.active_markdown_buf.len();
                push_text_from_block(&chunk.content, &mut self.active_markdown_buf);
                let added = &self.active_markdown_buf[prev_buf_len..];
                if added.is_empty() {
                    return ops;
                }

                // Fast path: while streaming inside an unclosed ``` fenced code block, append
                // directly into the tail `CodeBlock` in O(chunk_len) instead of re-parsing the
                // entire code block on every token.
                if self.active_tail_is_open_code
                    && !added.contains('\r')
                    && !self.active_markdown_buf[..prev_buf_len].ends_with('\r')
                    && let Some(base_idx) = self.active_msg_start_idx
                    && self.active_msg_len > 0
                {
                    let last_idx = base_idx + self.active_msg_len - 1;
                    let check_from = self.active_markdown_buf[..prev_buf_len]
                        .rfind('\n')
                        .map_or(0, |i| i + 1);
                    let closes_fence = self.active_markdown_buf[check_from..]
                        .split('\n')
                        .any(|line| line.trim().starts_with("```"));
                    if !closes_fence
                        && let Some(code_blk) = self
                            .items
                            .get_mut(last_idx)
                            .and_then(ChatBlockItem::as_code_mut)
                    {
                        if self.active_code_had_trailing_nl {
                            code_blk.code.push('\n');
                        }
                        code_blk.code.push_str(added);
                        if code_blk.code.ends_with('\n') {
                            code_blk.code.pop();
                            self.active_code_had_trailing_nl = true;
                        } else {
                            self.active_code_had_trailing_nl = false;
                        }
                        ops.push(ListOp::Remeasure(last_idx..last_idx + 1));
                        return ops;
                    }
                }

                let tracked = split_markdown_blocks_tracked(&self.active_markdown_buf);
                if tracked.is_empty() {
                    return ops;
                }
                let last_block_start = tracked.last().map_or(0, |t| t.start_byte);
                let last_is_code = tracked
                    .last()
                    .is_some_and(|t| t.block.kind == ParsedBlockKind::Code);

                let mut start_idx = self.active_msg_start_idx;
                let prev_len = self.active_msg_len;
                let mut parsed_len = tracked.len();
                let overlap = if start_idx.is_some() {
                    prev_len.min(parsed_len)
                } else {
                    0
                };
                let tail_is_turn_end =
                    start_idx.is_some_and(|base_idx| base_idx + prev_len == self.items.len());
                // Freeze blocks older than the 2-block sliding tail once finalized so
                // streaming stays O(1) per chunk without losing table/HR transitions.
                let freeze_advance = parsed_len.saturating_sub(2);
                let drain_bytes = if freeze_advance > 0 {
                    tracked[freeze_advance].start_byte
                } else {
                    0
                };

                for (offset, tracked_block) in tracked.into_iter().enumerate() {
                    let block = tracked_block.block;
                    if offset < overlap
                        && let Some(base_idx) = start_idx
                    {
                        let idx = base_idx + offset;
                        let new_is_last = tail_is_turn_end && offset + 1 == parsed_len;
                        if let Some(existing) = self.items.get_mut(idx) {
                            if item_matches_parsed_block(existing, &block) {
                                if existing.is_last_in_turn != new_is_last {
                                    existing.is_last_in_turn = new_is_last;
                                    ops.push(ListOp::Remeasure(idx..idx + 1));
                                }
                            } else {
                                let id = existing.id;
                                let is_first = existing.is_first_in_turn;
                                let mut item = make_text_block_with_id(
                                    id,
                                    self.current_turn_id,
                                    AuthorRole::Agent,
                                    block,
                                );
                                item.is_first_in_turn = is_first;
                                item.is_last_in_turn = new_is_last;
                                item.content_revision = existing.content_revision.wrapping_add(1);
                                *existing = item;
                                ops.push(ListOp::Remeasure(idx..idx + 1));
                            }
                        }
                    } else {
                        let item = self.make_text_block(AuthorRole::Agent, block);
                        let pushed_idx = self.push_block(item, &mut ops);
                        if start_idx.is_none() {
                            start_idx = Some(pushed_idx);
                        }
                    }
                }

                if prev_len > parsed_len
                    && let Some(base_idx) = start_idx
                {
                    let rem_start = (base_idx + parsed_len).min(self.items.len());
                    let rem_end = (base_idx + prev_len).min(self.items.len());
                    if rem_start < rem_end {
                        self.items.drain(rem_start..rem_end);
                        self.recompute_turn_boundaries_around(
                            rem_start.saturating_sub(1)..=rem_start,
                        );
                        self.rebuild_tool_and_group_indices();
                        ops.push(ListOp::Splice {
                            range: rem_start..rem_end,
                            count: 0,
                        });
                    }
                }

                if freeze_advance > 0 && drain_bytes > 0 {
                    self.active_markdown_buf.drain(..drain_bytes);
                    start_idx = start_idx.map(|s| s + freeze_advance);
                    parsed_len -= freeze_advance;
                }

                let tail_start = last_block_start.saturating_sub(drain_bytes);
                let (open_code, had_trailing_nl) =
                    if last_is_code && tail_start < self.active_markdown_buf.len() {
                        detect_open_code_fence_tail(&self.active_markdown_buf[tail_start..])
                    } else {
                        (false, false)
                    };
                self.active_tail_is_open_code = open_code;
                self.active_code_had_trailing_nl = had_trailing_nl;
                self.active_msg_start_idx = start_idx;
                self.active_msg_len = parsed_len;
            }
            SessionUpdate::ToolCall(tc) => {
                self.finish_active_thought(&mut ops);
                self.begin_turn(AuthorRole::Agent, &mut ops);
                self.reset_active_message_state();

                let tool_id = tc.tool_call_id.0.to_string();
                let badge = ToolBadge::from_tool_kind(tc.kind);
                let cat = tool_kind_group_label(tc.kind);
                let status = ToolStatus::from_acp(tc.status);
                let detail = format_tool_detail(
                    &tc.content,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                let mut tool_diffs = extract_tool_diffs(
                    badge,
                    &tc.content,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                let resolved_title = resolve_tool_title(
                    badge,
                    &tc.title,
                    &tc.content,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                let file_path = extract_tool_file_path(
                    badge,
                    &tc.title,
                    &tc.content,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                if !tool_id.is_empty()
                    && self.apply_duplicate_tool_call_update(
                        &tool_id,
                        status,
                        &resolved_title,
                        file_path.as_deref(),
                        &detail,
                        &tool_diffs,
                        &mut ops,
                    )
                {
                    return ops;
                }
                if badge == ToolBadge::Edit && tool_diffs.is_empty() {
                    if let Some(pos) = self
                        .pending_fs_writes
                        .iter()
                        .rposition(|(p, _, _)| paths_match_loose(&resolved_title, p))
                    {
                        let (path, old_text, new_text) = self.pending_fs_writes.remove(pos);
                        tool_diffs.push(ToolDiff::new(path, old_text, new_text));
                    } else if status != ToolStatus::Completed
                        && let Some(full_path) =
                            extract_full_path(&tc.locations, tc.raw_input.as_ref())
                    {
                        self.pending_edit_snapshots.insert(
                            tool_id.clone(),
                            EditSnapshotSlot::LoadingBefore {
                                path: full_path.clone(),
                                pending_after: None,
                            },
                        );
                        self.pending_snapshot_ops
                            .push(PendingSnapshotOp::CaptureBefore {
                                tool_id: tool_id.clone(),
                                path: full_path,
                            });
                    }
                }
                let id = self.alloc_id();

                let new_item = ChatBlockItem::tool_call(
                    id,
                    self.current_turn_id,
                    ToolCallBlock {
                        tool_id: tool_id.into_boxed_str(),
                        badge,
                        status,
                        title: resolved_title.into_boxed_str(),
                        file_path: file_path.map(String::into_boxed_str),
                        detail,
                        diffs: tool_diffs,
                        body_blob: None,
                        content_revision: 0,
                    },
                );

                self.push_item_into_active_tool_group(cat, new_item, &mut ops);
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let tool_id = update.tool_call_id.0.to_string();
                let completed = matches!(update.fields.status, Some(ToolCallStatus::Completed));
                if let Some(&idx) = self.tool_index_by_id.get(&tool_id)
                    && let Some(item) = self.items.get_mut(idx)
                {
                    apply_tool_update_fields(item, update.fields);
                    let diffs_empty = item.as_tool_call().is_some_and(|t| t.diffs.is_empty());
                    self.finalize_tool_snapshot_on_update(&tool_id, diffs_empty, completed);
                    ops.push(ListOp::Remeasure(idx..idx + 1));
                    return ops;
                }
                let mut matched_diffs_empty: Option<bool> = None;
                for children in self.collapsed_groups.values_mut() {
                    if let Some(item) = children.iter_mut().find(|c| c.tool_id() == tool_id) {
                        apply_tool_update_fields(item, update.fields);
                        matched_diffs_empty =
                            Some(item.as_tool_call().is_some_and(|t| t.diffs.is_empty()));
                        break;
                    }
                }
                if let Some(diffs_empty) = matched_diffs_empty {
                    self.finalize_tool_snapshot_on_update(&tool_id, diffs_empty, completed);
                }
            }
            SessionUpdate::Plan(plan) => {
                self.finish_active_thought(&mut ops);
                self.begin_turn(AuthorRole::Agent, &mut ops);
                self.clear_active_tool_group(Some(&mut ops));
                self.reset_active_message_state();

                let all_done = !plan.entries.is_empty()
                    && plan
                        .entries
                        .iter()
                        .all(|e| matches!(e.status, PlanEntryStatus::Completed));

                let mut plan_lines = Vec::with_capacity(plan.entries.len());
                for entry in &plan.entries {
                    let (mark, done, in_progress) = match entry.status {
                        PlanEntryStatus::Completed => ("✓", true, false),
                        PlanEntryStatus::InProgress => ("◐", false, true),
                        _ => ("○", false, false),
                    };
                    plan_lines.push(PlanLine {
                        mark,
                        done,
                        in_progress,
                        text: entry.content.clone(),
                    });
                }

                let status = if all_done {
                    ToolStatus::Completed
                } else {
                    ToolStatus::InProgress
                };

                if let Some(idx) = self.active_plan_idx {
                    if let Some(item) = self.items.get_mut(idx)
                        && item.as_plan().is_some_and(|plan_block| {
                            plan_block.lines != plan_lines || plan_block.status != status
                        })
                        && let Some(plan_block) = item.as_plan_mut()
                    {
                        plan_block.lines = plan_lines;
                        plan_block.status = status;
                        ops.push(ListOp::Remeasure(idx..idx + 1));
                    }
                } else {
                    let id = self.alloc_id();
                    let item = ChatBlockItem::plan(id, self.current_turn_id, status, plan_lines);
                    let idx = self.push_block(item, &mut ops);
                    self.active_plan_idx = Some(idx);
                }

                if all_done && self.is_streaming {
                    self.is_streaming = false;
                    self.status_text = "Ready".to_string();
                }
            }
            SessionUpdate::UsageUpdate(usage) if usage.size > 0 => {
                self.context_usage = Some(ContextUsage {
                    used: usage.used,
                    total: usage.size,
                });
            }
            SessionUpdate::ConfigOptionUpdate(cfg) => {
                // Historical config_option_update during session/load replay must not
                // overwrite confirmed live configuration returned by the session response.
                if !self.is_replaying {
                    self.config_options =
                        crate::acp_client::convert_acp_config_options(&cfg.config_options);
                }
            }
            SessionUpdate::SessionInfoUpdate(info) => match info.title {
                MaybeUndefined::Undefined => {}
                MaybeUndefined::Null => self.session_info_title = None,
                MaybeUndefined::Value(t) => {
                    let trimmed = t.trim();
                    self.session_info_title = (!trimmed.is_empty()).then(|| trimmed.to_string());
                }
            },
            SessionUpdate::SessionMessage(msg) => {
                self.apply_session_message_update(msg, notif_session_id.0.as_ref(), &mut ops);
            }
            SessionUpdate::SessionMessageChunk(chunk) => {
                self.apply_session_message_chunk_update(&chunk, &mut ops);
            }
            SessionUpdate::CompactionUpdate(update) => {
                self.apply_compaction_update(update, &mut ops);
            }
            SessionUpdate::CompactionSummaryChunk(chunk) => {
                self.apply_compaction_summary_chunk(&chunk, &mut ops);
            }
            _ => {}
        }
        ops
    }

    fn compaction_tool_id(compaction_id: &str) -> String {
        format!("__aera_compaction_{compaction_id}")
    }

    fn compaction_status_and_title(
        status: &agent_client_protocol::v1::schema::CompactionStatus,
    ) -> (ToolStatus, &'static str) {
        use agent_client_protocol::v1::schema::CompactionStatus;
        match status {
            CompactionStatus::InProgress => (ToolStatus::InProgress, "Compacting context…"),
            CompactionStatus::Completed => (ToolStatus::Completed, "Context compacted"),
            CompactionStatus::Failed => (ToolStatus::Failed, "Compaction failed"),
            CompactionStatus::Cancelled => (ToolStatus::Cancelled, "Compaction canceled"),
            _ => (ToolStatus::Completed, "Context compaction"),
        }
    }

    fn push_compaction_summary_block(block: &ContentBlock, dst: &mut String) {
        use agent_client_protocol::v1::schema::EmbeddedResourceResource;

        match block {
            ContentBlock::Resource(res) => {
                if let EmbeddedResourceResource::TextResourceContents(tc) = &res.resource {
                    if !dst.is_empty() && !dst.ends_with('\n') && !tc.text.starts_with('\n') {
                        dst.push('\n');
                    }
                    dst.push_str(&tc.text);
                }
            }
            _ => push_text_from_block(block, dst),
        }
    }

    fn update_existing_compaction_tool(
        &mut self,
        tool_id: &str,
        status: Option<ToolStatus>,
        title: Option<&'static str>,
        detail: &str,
        ops: &mut Vec<ListOp>,
    ) -> bool {
        let apply = |item: &mut ChatBlockItem| {
            let Some(tool) = item.as_tool_call_mut() else {
                return false;
            };
            if let Some(st) = status {
                tool.status = st;
            }
            if let Some(t) = title {
                tool.title = t.into();
            }
            tool.detail.clear();
            tool.detail.push_str(detail);
            tool.body_blob = None;
            tool.bump_revision();
            if !tool.has_body() {
                item.expanded = false;
            }
            true
        };

        if let Some(&idx) = self.tool_index_by_id.get(tool_id)
            && let Some(item) = self.items.get_mut(idx)
            && apply(item)
        {
            ops.push(ListOp::Remeasure(idx..idx + 1));
            return true;
        }
        for children in self.collapsed_groups.values_mut() {
            if let Some(item) = children.iter_mut().find(|c| c.tool_id() == tool_id)
                && apply(item)
            {
                return true;
            }
        }
        false
    }

    fn apply_compaction_update(
        &mut self,
        update: agent_client_protocol::v1::schema::CompactionUpdate,
        ops: &mut Vec<ListOp>,
    ) {
        let cid = update.compaction_id.0.as_ref();
        let tool_id = Self::compaction_tool_id(cid);
        let (next_status, next_title) = Self::compaction_status_and_title(&update.status);

        let detail = {
            let state = self.compaction_details.entry(cid.to_string()).or_default();
            match update.summary {
                MaybeUndefined::Undefined => {}
                MaybeUndefined::Null => state.summary.clear(),
                MaybeUndefined::Value(blocks) => {
                    state.summary.clear();
                    for b in &blocks {
                        Self::push_compaction_summary_block(b, &mut state.summary);
                    }
                }
            }
            match update.error {
                MaybeUndefined::Undefined => {}
                MaybeUndefined::Null => state.error = None,
                MaybeUndefined::Value(err) => {
                    state.error = (!err.trim().is_empty()).then_some(err);
                }
            }
            state.format_detail()
        };

        if self.update_existing_compaction_tool(
            &tool_id,
            Some(next_status),
            Some(next_title),
            &detail,
            ops,
        ) {
            return;
        }

        self.remove_loading_placeholders(ops);
        self.finish_active_thought(ops);
        self.begin_turn(AuthorRole::Agent, ops);
        self.reset_active_message_state();

        let id = self.alloc_id();
        let new_item = ChatBlockItem::tool_call(
            id,
            self.current_turn_id,
            ToolCallBlock {
                tool_id: tool_id.into_boxed_str(),
                badge: ToolBadge::Compact,
                status: next_status,
                title: next_title.into(),
                file_path: None,
                detail,
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        );
        self.push_item_into_active_tool_group("compact", new_item, ops);
    }

    fn apply_compaction_summary_chunk(
        &mut self,
        chunk: &agent_client_protocol::v1::schema::CompactionSummaryChunk,
        ops: &mut Vec<ListOp>,
    ) {
        let cid = chunk.compaction_id.0.as_ref();
        let tool_id = Self::compaction_tool_id(cid);
        let (changed, detail) = {
            let state = self.compaction_details.entry(cid.to_string()).or_default();
            let prev_len = state.summary.len();
            Self::push_compaction_summary_block(&chunk.content, &mut state.summary);
            (state.summary.len() != prev_len, state.format_detail())
        };

        if self.tool_index_by_id.contains_key(&tool_id)
            || self
                .collapsed_groups
                .values()
                .flatten()
                .any(|c| c.tool_id() == tool_id)
        {
            if changed {
                let _ = self.update_existing_compaction_tool(&tool_id, None, None, &detail, ops);
            }
            return;
        }

        self.remove_loading_placeholders(ops);
        self.finish_active_thought(ops);
        self.begin_turn(AuthorRole::Agent, ops);
        self.reset_active_message_state();

        let id = self.alloc_id();
        let new_item = ChatBlockItem::tool_call(
            id,
            self.current_turn_id,
            ToolCallBlock {
                tool_id: tool_id.into_boxed_str(),
                badge: ToolBadge::Compact,
                status: ToolStatus::InProgress,
                title: "Compacting context…".into(),
                file_path: None,
                detail,
                diffs: Vec::new(),
                body_blob: None,
                content_revision: 0,
            },
        );
        self.push_item_into_active_tool_group("compact", new_item, ops);
    }

    fn find_session_message_idx(&self, message_id: &str) -> Option<usize> {
        if let Some(&idx) = self.session_message_index_by_id.get(message_id)
            && self.items.get(idx).is_some_and(|item| {
                item.as_session_message()
                    .is_some_and(|existing| existing.message_id == message_id)
            })
        {
            return Some(idx);
        }
        self.items.iter().rposition(|item| {
            item.as_session_message()
                .is_some_and(|existing| existing.message_id == message_id)
        })
    }

    fn find_subagent_card_idx(&self, session_id: &str) -> Option<usize> {
        if let Some(&idx) = self.subagent_card_index_by_id.get(session_id)
            && self.items.get(idx).is_some_and(|item| {
                item.as_subagent_card()
                    .is_some_and(|existing| existing.session_id == session_id)
            })
        {
            return Some(idx);
        }
        self.items.iter().rposition(|item| {
            item.as_subagent_card()
                .is_some_and(|existing| existing.session_id == session_id)
        })
    }

    fn insert_pending_session_message(&mut self, message_id: String, block: SessionMessageBlock) {
        const MAX_PENDING_SESSION_MESSAGES: usize = 256;
        if !self.pending_session_messages.contains_key(&message_id)
            && self.pending_session_messages.len() >= MAX_PENDING_SESSION_MESSAGES
            && let Some(evict_key) = self.pending_session_messages.keys().next().cloned()
        {
            self.pending_session_messages.remove(&evict_key);
        }
        self.pending_session_messages.insert(message_id, block);
    }

    fn apply_session_message_update(
        &mut self,
        msg: SessionMessage,
        enclosing_session_id: &str,
        ops: &mut Vec<ListOp>,
    ) {
        let message_id_str = msg.message_id.0.as_ref();
        if let Some(idx) = self.find_session_message_idx(message_id_str) {
            let became_empty = if let Some(existing) = self.items[idx].as_session_message_mut() {
                patch_session_message_fields(existing, msg, enclosing_session_id);
                existing.markdown.trim().is_empty()
            } else {
                false
            };
            if became_empty {
                let removed = self.items.remove(idx);
                if let BlockPayload::SessionMessage(block) = removed.payload {
                    let mid = block.message_id.clone();
                    self.insert_pending_session_message(mid, *block);
                }
                self.shift_cached_indices_after_splice(idx, 1, 0);
                if idx < self.items.len() {
                    self.recompute_turn_boundaries_around(idx..=idx);
                } else if !self.items.is_empty() {
                    let last = self.items.len() - 1;
                    self.recompute_turn_boundaries_around(last..=last);
                }
                self.rebuild_tool_and_group_indices();
                ops.push(ListOp::Splice {
                    range: idx..idx + 1,
                    count: 0,
                });
                if idx > 0 {
                    ops.push(ListOp::Remeasure((idx - 1)..idx));
                }
                if idx < self.items.len() {
                    ops.push(ListOp::Remeasure(idx..idx + 1));
                }
            } else {
                ops.push(ListOp::Remeasure(idx..idx + 1));
            }
            return;
        }

        let message_id = message_id_str.to_string();
        let mut block = self
            .pending_session_messages
            .remove(&message_id)
            .unwrap_or_else(|| SessionMessageBlock {
                message_id: message_id.clone(),
                sender_session_id: None,
                recipient_session_id: None,
                sender_message_id: None,
                recipient_message_id: None,
                sender_label: None,
                recipient_label: None,
                is_outgoing: false,
                markdown: String::new(),
            });
        patch_session_message_fields(&mut block, msg, enclosing_session_id);
        // Keep metadata-only / opaque (e.g. encrypted Codex) messages out of the
        // visible transcript until non-empty content arrives, so they neither
        // render empty cards nor split active tool groups.
        if block.markdown.trim().is_empty() {
            self.insert_pending_session_message(message_id, block);
            return;
        }

        self.push_visible_session_message(block, ops);
    }

    fn apply_session_message_chunk_update(
        &mut self,
        chunk: &SessionMessageChunk,
        ops: &mut Vec<ListOp>,
    ) {
        let message_id_str = chunk.message_id.0.as_ref();
        if let Some(idx) = self.find_session_message_idx(message_id_str) {
            if let Some(existing) = self.items[idx].as_session_message_mut() {
                let prev_len = existing.markdown.len();
                push_text_from_block(&chunk.content, &mut existing.markdown);
                if existing.markdown.len() > prev_len {
                    ops.push(ListOp::Remeasure(idx..idx + 1));
                }
            }
            return;
        }

        let mut piece = String::new();
        push_text_from_block(&chunk.content, &mut piece);
        if piece.is_empty() {
            return;
        }

        let message_id = message_id_str.to_string();
        let mut block = self
            .pending_session_messages
            .remove(&message_id)
            .unwrap_or_else(|| SessionMessageBlock {
                message_id: message_id.clone(),
                sender_session_id: None,
                recipient_session_id: None,
                sender_message_id: None,
                recipient_message_id: None,
                sender_label: None,
                recipient_label: None,
                is_outgoing: false,
                markdown: String::new(),
            });
        block.markdown.push_str(&piece);
        if block.markdown.trim().is_empty() {
            self.insert_pending_session_message(message_id, block);
            return;
        }

        self.push_visible_session_message(block, ops);
    }

    fn push_visible_session_message(&mut self, block: SessionMessageBlock, ops: &mut Vec<ListOp>) {
        self.finish_active_thought(ops);
        self.begin_turn(AuthorRole::Agent, ops);
        self.clear_active_tool_group(Some(ops));
        self.reset_active_message_state();

        let id = self.alloc_id();
        let message_id = block.message_id.clone();
        let item = ChatBlockItem::session_message(id, self.current_turn_id, block);
        self.push_block(item, ops);
        if !message_id.is_empty() {
            self.session_message_index_by_id
                .insert(message_id, self.items.len() - 1);
        }
    }

    /// Inserts or updates the in-stream [`SubagentCardBlock`] for `card.session_id`.
    pub fn upsert_subagent_card(&mut self, card: SubagentCardBlock) -> Vec<ListOp> {
        let mut ops = Vec::new();
        if let Some(idx) = self.find_subagent_card_idx(&card.session_id) {
            if self.items[idx]
                .as_subagent_card()
                .is_some_and(|existing| *existing == card)
            {
                return ops;
            }
            if let Some(existing) = self.items[idx].as_subagent_card_mut() {
                *existing = card;
                ops.push(ListOp::Remeasure(idx..idx + 1));
            }
            return ops;
        }

        self.finish_active_thought(&mut ops);
        self.begin_turn(AuthorRole::Agent, &mut ops);
        self.clear_active_tool_group(Some(&mut ops));
        self.reset_active_message_state();

        let id = self.alloc_id();
        let session_id = card.session_id.clone();
        let item = ChatBlockItem::subagent_card(id, self.current_turn_id, card);
        self.push_block(item, &mut ops);
        if !session_id.is_empty() {
            self.subagent_card_index_by_id
                .insert(session_id, self.items.len() - 1);
        }
        ops
    }

    /// Updates display labels on all `SessionMessage` blocks using `resolve_label(session_id)`.
    pub fn refresh_session_message_labels(
        &mut self,
        resolve_label: impl Fn(&str) -> Option<String>,
    ) -> Vec<ListOp> {
        if !self.has_session_messages() {
            return Vec::new();
        }
        let mut ops = Vec::new();
        for (idx, item) in self.items.iter_mut().enumerate() {
            let needs_update = item.as_session_message().is_some_and(|msg| {
                let next_sender = msg.sender_session_id.as_deref().and_then(&resolve_label);
                let next_recipient = msg.recipient_session_id.as_deref().and_then(&resolve_label);
                next_sender != msg.sender_label || next_recipient != msg.recipient_label
            });
            if needs_update && let Some(msg) = item.as_session_message_mut() {
                msg.sender_label = msg.sender_session_id.as_deref().and_then(&resolve_label);
                msg.recipient_label = msg.recipient_session_id.as_deref().and_then(&resolve_label);
                ops.push(ListOp::Remeasure(idx..idx + 1));
            }
        }
        for msg in self.pending_session_messages.values_mut() {
            msg.sender_label = msg.sender_session_id.as_deref().and_then(&resolve_label);
            msg.recipient_label = msg.recipient_session_id.as_deref().and_then(&resolve_label);
        }
        ops
    }

    /// Returns `(tool_call_count, latest_activity_preview)` for summarizing a subagent's live work.
    #[must_use]
    pub fn latest_activity_summary(&self) -> (usize, Option<String>) {
        let mut tool_count = 0usize;
        for item in &self.items {
            if item.kind() == BlockKind::ToolCall {
                tool_count += 1;
            }
        }
        for children in self.collapsed_groups.values() {
            for child in children {
                if child.kind() == BlockKind::ToolCall {
                    tool_count += 1;
                }
            }
        }

        let latest = self
            .items
            .iter()
            .rev()
            .find_map(|item| match &item.payload {
                BlockPayload::ToolCall(tool) => {
                    let title = tool.title.trim();
                    if title.is_empty() {
                        Some(tool.badge.as_str().to_string())
                    } else {
                        Some(format!("{} {title}", tool.badge.as_str()))
                    }
                }
                BlockPayload::ToolGroup { title, .. } => {
                    if let Some(last_tool) =
                        self.collapsed_groups
                            .get(&item.group_id)
                            .and_then(|children| {
                                children.iter().rev().find_map(ChatBlockItem::as_tool_call)
                            })
                    {
                        let t = last_tool.title.trim();
                        if t.is_empty() {
                            Some(last_tool.badge.as_str().to_string())
                        } else {
                            Some(format!("{} {t}", last_tool.badge.as_str()))
                        }
                    } else {
                        let t = title.trim();
                        (!t.is_empty()).then(|| t.to_string())
                    }
                }
                BlockPayload::Thought(thought) => {
                    let t = thought.title.trim();
                    Some(if t.is_empty() {
                        "Thinking…".to_string()
                    } else {
                        t.to_string()
                    })
                }
                BlockPayload::Plan(plan) => plan
                    .lines
                    .iter()
                    .find(|l| l.in_progress)
                    .map(|l| l.text.trim().to_string())
                    .filter(|s| !s.is_empty()),
                BlockPayload::Text { markdown, .. } => markdown
                    .lines()
                    .map(str::trim)
                    .find(|l| !l.is_empty())
                    .map(str::to_string),
                _ => None,
            });

        (tool_count, latest)
    }

    /// Marks unfinished tool calls locally as [`ToolStatus::Cancelled`] per ACP cancellation rules.
    pub fn mark_unfinished_tools_cancelled(&mut self) -> Vec<ListOp> {
        let mut ops = Vec::new();
        for (idx, item) in self.items.iter_mut().enumerate() {
            let is_unfinished = item
                .as_tool_call()
                .is_some_and(|t| matches!(t.status, ToolStatus::Pending | ToolStatus::InProgress));
            if is_unfinished && let Some(tool) = item.as_tool_call_mut() {
                tool.status = ToolStatus::Cancelled;
                tool.bump_revision();
                ops.push(ListOp::Remeasure(idx..idx + 1));
            }
        }
        for children in self.collapsed_groups.values_mut() {
            for child in children {
                let is_unfinished = child.as_tool_call().is_some_and(|t| {
                    matches!(t.status, ToolStatus::Pending | ToolStatus::InProgress)
                });
                if is_unfinished && let Some(tool) = child.as_tool_call_mut() {
                    tool.status = ToolStatus::Cancelled;
                    tool.bump_revision();
                }
            }
        }
        ops
    }
}

/// Extracts session IDs referenced via `ToolCallContent::Session` inside a `ToolCall` or
/// `ToolCallUpdate` notification.
#[must_use]
pub fn extract_referenced_sessions(update: &SessionUpdate) -> Vec<String> {
    let content = match update {
        SessionUpdate::ToolCall(tc) => tc.content.as_slice(),
        SessionUpdate::ToolCallUpdate(upd) => upd.fields.content.as_deref().unwrap_or(&[]),
        _ => return Vec::new(),
    };
    let mut ids = Vec::new();
    for item in content {
        if let ToolCallContent::Session(sref) = item {
            let sid = sref.session_id.0.as_ref();
            if !sid.is_empty() && !ids.iter().any(|existing| existing == sid) {
                ids.push(sid.to_string());
            }
        }
    }
    ids
}

fn patch_session_message_fields(
    target: &mut SessionMessageBlock,
    msg: SessionMessage,
    enclosing_session_id: &str,
) {
    match msg.sender_session_id {
        MaybeUndefined::Undefined => {}
        MaybeUndefined::Null => target.sender_session_id = None,
        MaybeUndefined::Value(sid) => target.sender_session_id = Some(sid.0.to_string()),
    }
    match msg.recipient_session_id {
        MaybeUndefined::Undefined => {}
        MaybeUndefined::Null => target.recipient_session_id = None,
        MaybeUndefined::Value(sid) => target.recipient_session_id = Some(sid.0.to_string()),
    }
    match msg.sender_message_id {
        MaybeUndefined::Undefined => {}
        MaybeUndefined::Null => target.sender_message_id = None,
        MaybeUndefined::Value(mid) => target.sender_message_id = Some(mid.0.to_string()),
    }
    match msg.recipient_message_id {
        MaybeUndefined::Undefined => {}
        MaybeUndefined::Null => target.recipient_message_id = None,
        MaybeUndefined::Value(mid) => target.recipient_message_id = Some(mid.0.to_string()),
    }
    match msg.content {
        MaybeUndefined::Undefined => {}
        MaybeUndefined::Null => target.markdown.clear(),
        MaybeUndefined::Value(blocks) => {
            target.markdown.clear();
            for block in &blocks {
                if !target.markdown.is_empty() {
                    target.markdown.push('\n');
                }
                push_text_from_block(block, &mut target.markdown);
            }
        }
    }
    target.is_outgoing = !enclosing_session_id.is_empty()
        && target.sender_session_id.as_deref() == Some(enclosing_session_id)
        && target.recipient_session_id.as_deref() != Some(enclosing_session_id);
}

fn make_text_block_with_id(
    id: u64,
    turn_id: i32,
    role: AuthorRole,
    block: ParsedBlock,
) -> ChatBlockItem {
    match block.kind {
        ParsedBlockKind::Code => {
            ChatBlockItem::code(id, turn_id, role, block.code_lang, block.raw_text)
                .with_fence_closed(block.fence_closed)
        }
        ParsedBlockKind::Heading => ChatBlockItem::text(
            id,
            turn_id,
            role,
            TextKind::Heading,
            block.markdown,
            Some(&block.raw_text),
        ),
        ParsedBlockKind::Paragraph => ChatBlockItem::text(
            id,
            turn_id,
            role,
            TextKind::Paragraph,
            block.markdown,
            Some(&block.raw_text),
        ),
        ParsedBlockKind::ListItem => ChatBlockItem::text(
            id,
            turn_id,
            role,
            TextKind::ListItem,
            block.markdown,
            Some(&block.raw_text),
        ),
        ParsedBlockKind::Quote => ChatBlockItem::text(
            id,
            turn_id,
            role,
            TextKind::Quote,
            block.markdown,
            Some(&block.raw_text),
        ),
        ParsedBlockKind::Table => ChatBlockItem::text(
            id,
            turn_id,
            role,
            TextKind::Table,
            block.markdown,
            Some(&block.raw_text),
        ),
        ParsedBlockKind::ThematicBreak => ChatBlockItem::thematic_break(id, turn_id, role),
        ParsedBlockKind::Image { alt, url } => ChatBlockItem::image(
            id,
            turn_id,
            role,
            ImageBlock::from_uri(url, Some(alt.as_str())),
        ),
    }
}

fn item_matches_parsed_block(existing: &ChatBlockItem, block: &ParsedBlock) -> bool {
    match (&existing.payload, &block.kind) {
        (BlockPayload::Code(code), ParsedBlockKind::Code) => {
            code.lang.as_ref() == block.code_lang
                && code.code == block.raw_text
                && code.fence_closed == block.fence_closed
        }
        (
            BlockPayload::Text {
                kind,
                markdown,
                raw_override,
            },
            ParsedBlockKind::Heading,
        ) => {
            *kind == TextKind::Heading
                && markdown.as_ref() == block.markdown
                && raw_override.as_deref().unwrap_or(markdown) == block.raw_text
        }
        (
            BlockPayload::Text {
                kind,
                markdown,
                raw_override,
            },
            ParsedBlockKind::Paragraph,
        ) => {
            *kind == TextKind::Paragraph
                && markdown.as_ref() == block.markdown
                && raw_override.as_deref().unwrap_or(markdown) == block.raw_text
        }
        (
            BlockPayload::Text {
                kind,
                markdown,
                raw_override,
            },
            ParsedBlockKind::ListItem,
        ) => {
            *kind == TextKind::ListItem
                && markdown.as_ref() == block.markdown
                && raw_override.as_deref().unwrap_or(markdown) == block.raw_text
        }
        (
            BlockPayload::Text {
                kind,
                markdown,
                raw_override,
            },
            ParsedBlockKind::Quote,
        ) => {
            *kind == TextKind::Quote
                && markdown.as_ref() == block.markdown
                && raw_override.as_deref().unwrap_or(markdown) == block.raw_text
        }
        (
            BlockPayload::Text {
                kind,
                markdown,
                raw_override,
            },
            ParsedBlockKind::Table,
        ) => {
            *kind == TextKind::Table
                && markdown.as_ref() == block.markdown
                && raw_override.as_deref().unwrap_or(markdown) == block.raw_text
        }
        (BlockPayload::ThematicBreak, ParsedBlockKind::ThematicBreak) => true,
        (BlockPayload::Image(img), ParsedBlockKind::Image { alt, url }) => {
            img.source_uri.as_deref() == Some(url.as_str())
                && img.alt.as_deref().unwrap_or("") == alt.trim()
        }
        _ => false,
    }
}

/// Extracts the thought title from the first non-empty line only and reports whether
/// that line is already newline-terminated (so subsequent chunks cannot change the title).
pub(super) fn thought_title_from_prefix(buf: &str) -> (String, bool) {
    let trimmed_start = buf.trim_start();
    if trimmed_start.is_empty() {
        return ("Thought Process".to_string(), false);
    }
    let (raw_line, has_newline) = match trimmed_start.find('\n') {
        Some(nl) => (&trimmed_start[..nl], true),
        None => (trimmed_start, false),
    };
    let first_line = raw_line.trim();
    if first_line.is_empty() {
        return ("Thought Process".to_string(), false);
    }
    let title = first_line
        .strip_prefix("**")
        .and_then(|s| s.strip_suffix("**"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(first_line)
        .to_string();
    (title, has_newline)
}

/// Returns `(is_open_code_fence, had_trailing_nl)` for a tail markdown slice whose last
/// parsed block is a `Code` block.
fn detect_open_code_fence_tail(tail: &str) -> (bool, bool) {
    let Some(first_nl) = tail.find('\n') else {
        return (false, false);
    };
    let opening = tail[..first_nl].trim();
    if !opening.starts_with("```") {
        return (false, false);
    }
    if tail.contains('\r') {
        return (false, false);
    }
    let body = &tail[first_nl + 1..];
    let closed = body.split('\n').any(|l| l.trim().starts_with("```"));
    if closed {
        (false, false)
    } else {
        (true, body.ends_with('\n'))
    }
}

fn content_block_has_text(block: &ContentBlock) -> bool {
    match block {
        ContentBlock::Text(t) => !t.text.is_empty(),
        ContentBlock::ResourceLink(_) => true,
        _ => false,
    }
}

fn content_block_has_non_whitespace(block: &ContentBlock) -> bool {
    match block {
        ContentBlock::Text(t) => !t.text.trim_start().is_empty(),
        ContentBlock::ResourceLink(_) => true,
        _ => false,
    }
}
