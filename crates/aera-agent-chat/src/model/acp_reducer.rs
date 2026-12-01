use super::{
    AuthorRole, BlockKind, ChatBlockItem, ChatSessionModel, ContentBlock, ContextUsage,
    EditSnapshotSlot, ListOp, PendingSnapshotOp, PersistedImage, PlanEntryStatus, PlanLine,
    PromptPart, SessionNotification, SessionUpdate, ToolCallStatus, ToolDiff, apply_snapshot_diff,
    apply_tool_update_fields, encode_base64, extract_full_path, extract_text_from_block,
    extract_tool_diffs, format_tool_detail, paths_match_loose, resolve_tool_title,
    split_markdown_blocks, strip_injected_system_instructions, tool_kind_badge,
    tool_kind_group_label, tool_status_str,
};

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
        if !self.is_streaming {
            return false;
        }
        if self.active_group_id == Some(group_id) {
            return true;
        }
        if let Some(children) = self.collapsed_groups.get(&group_id) {
            return children.iter().any(|c| c.tool_status == "in_progress");
        }
        self.items.iter().any(|c| {
            c.kind == BlockKind::ToolCall
                && c.group_id == group_id
                && c.tool_status == "in_progress"
        })
    }

    pub fn turn_has_tool_calls(&self, turn_id: i32) -> bool {
        self.items.iter().any(|b| {
            if b.turn_id != turn_id {
                return false;
            }
            match b.kind {
                BlockKind::ToolCall => b.code_lang != "Think",
                BlockKind::ToolGroup => self
                    .collapsed_groups
                    .get(&b.group_id)
                    .is_some_and(|children| children.iter().any(|c| c.code_lang != "Think")),
                _ => false,
            }
        })
    }

    pub fn turn_tool_diffs(&self, turn_id: i32) -> Vec<ToolDiff> {
        let mut diffs = Vec::new();
        for item in &self.items {
            if item.turn_id != turn_id {
                continue;
            }
            if item.kind == BlockKind::ToolCall {
                diffs.extend(item.tool_diffs.iter().cloned());
            } else if item.kind == BlockKind::ToolGroup
                && let Some(children) = self.collapsed_groups.get(&item.group_id)
            {
                for child in children {
                    diffs.extend(child.tool_diffs.iter().cloned());
                }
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
                b.turn_id == turn_id && b.author == AuthorRole::User && b.kind != BlockKind::Image
            })
            .map(|b| b.raw_text.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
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

    pub fn begin_user_and_agent_turn(&mut self, text: &str) -> (u32, Vec<ListOp>) {
        self.begin_user_parts_and_agent_turn(&[PromptPart::Text(text.to_string())])
    }

    pub fn begin_user_parts_and_agent_turn(&mut self, parts: &[PromptPart]) -> (u32, Vec<ListOp>) {
        self.stream_seq += 1;
        let seq = self.stream_seq;
        let mut ops = Vec::new();
        self.begin_turn(AuthorRole::User);

        for part in parts {
            match part {
                PromptPart::Text(text) => {
                    if text.lines().any(|l| l.trim_start().starts_with('>')) {
                        for block in split_markdown_blocks(text) {
                            let item = self.make_text_block(AuthorRole::User, block);
                            self.push_block(item, &mut ops);
                        }
                    } else {
                        let id = self.alloc_id();
                        let item = ChatBlockItem {
                            id,
                            kind: BlockKind::Text,
                            turn_id: self.current_turn_id,
                            group_id: 0,
                            author: AuthorRole::User,
                            is_first_in_turn: false,
                            is_last_in_turn: true,
                            markdown: text.clone(),
                            raw_text: text.clone(),
                            code_lang: String::new(),
                            tool_id: String::new(),
                            tool_title: String::new(),
                            tool_status: String::new(),
                            tool_detail: String::new(),
                            tool_diffs: Vec::new(),
                            plan_lines: Vec::new(),
                            image: None,
                            image_size: None,
                            image_data: None,
                            edited_files: None,
                            checkpoint: None,
                            expanded: false,
                        };
                        self.push_block(item, &mut ops);
                    }
                }
                PromptPart::Image(img) => {
                    let id = self.alloc_id();
                    let item = ChatBlockItem {
                        id,
                        kind: BlockKind::Image,
                        turn_id: self.current_turn_id,
                        group_id: 0,
                        author: AuthorRole::User,
                        is_first_in_turn: false,
                        is_last_in_turn: true,
                        markdown: String::new(),
                        raw_text: "[image]".to_string(),
                        code_lang: String::new(),
                        tool_id: String::new(),
                        tool_title: String::new(),
                        tool_status: String::new(),
                        tool_detail: String::new(),
                        tool_diffs: Vec::new(),
                        plan_lines: Vec::new(),
                        image: Some(img.gpui_image.clone()),
                        image_size: Some((img.width, img.height)),
                        image_data: Some(PersistedImage {
                            data: encode_base64(&img.bytes),
                            mime_type: img.mime_type.clone(),
                            hash: None,
                        }),
                        edited_files: None,
                        checkpoint: None,
                        expanded: false,
                    };
                    self.push_block(item, &mut ops);
                }
            }
        }

        self.begin_turn(AuthorRole::Agent);
        self.is_streaming = true;
        self.status_text = "Streaming mock ACP v1…".to_string();

        let id = self.alloc_id();
        let loading_item = ChatBlockItem {
            id,
            kind: BlockKind::Loading,
            turn_id: self.current_turn_id,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: true,
            is_last_in_turn: true,
            markdown: String::new(),
            raw_text: "Thinking...".to_string(),
            code_lang: String::new(),
            tool_id: String::new(),
            tool_title: String::new(),
            tool_status: String::new(),
            tool_detail: String::new(),
            tool_diffs: Vec::new(),
            plan_lines: Vec::new(),
            image: None,
            image_size: None,
            image_data: None,
            edited_files: None,
            checkpoint: None,
            expanded: false,
        };
        let loading_idx = self.push_block(loading_item, &mut ops);
        self.loading_placeholder_idx = Some(loading_idx);
        (seq, ops)
    }

    #[allow(clippy::redundant_else)]
    pub fn toggle_expanded(&mut self, idx: usize) -> Vec<ListOp> {
        let Some(mut item) = self.items.get(idx).cloned() else {
            return Vec::new();
        };

        if item.kind == BlockKind::ToolGroup {
            let gid = item.group_id;
            if item.expanded {
                let mut children = Vec::new();
                let mut remove_end = idx + 1;
                while let Some(next) = self.items.get(remove_end) {
                    if next.kind == BlockKind::ToolCall && next.group_id == gid {
                        remove_end += 1;
                    } else {
                        break;
                    }
                }
                let removed_count = remove_end - (idx + 1);
                let mut last_was_last_in_turn = false;
                if removed_count > 0 {
                    children.extend(self.items.drain((idx + 1)..remove_end));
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
                self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
                return vec![
                    ListOp::Splice {
                        range: (idx + 1)..remove_end,
                        count: 0,
                    },
                    ListOp::Remeasure(idx..idx + 1),
                ];
            } else {
                item.expanded = true;
                let header_was_last = item.is_last_in_turn;
                if header_was_last {
                    item.is_last_in_turn = false;
                }
                self.items[idx] = item;
                let mut inserted_count = 0;
                if let Some(mut children) = self.collapsed_groups.remove(&gid) {
                    let len = children.len();
                    for (offset, child) in children.iter_mut().enumerate() {
                        child.is_first_in_turn = false;
                        child.is_last_in_turn = header_was_last && (offset + 1 == len);
                    }
                    inserted_count = len;
                    self.items.splice((idx + 1)..=idx, children);
                }
                self.rebuild_tool_and_group_indices();
                self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
                return vec![
                    ListOp::Splice {
                        range: (idx + 1)..(idx + 1),
                        count: inserted_count,
                    },
                    ListOp::Remeasure(idx..idx + 1),
                ];
            }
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

    pub(super) fn clear_active_tool_group(&mut self) {
        self.active_group_id = None;
        self.active_group_header_idx = None;
        self.active_group_counts.clear();
    }

    pub(super) fn finish_active_thought(&mut self, ops: &mut Vec<ListOp>) {
        let Some(thought_id) = self.active_thought_id.take() else {
            self.active_thought_msg_key = None;
            self.active_thought_buf.clear();
            return;
        };
        self.active_thought_msg_key = None;
        self.active_thought_buf.clear();

        if let Some(&idx) = self.tool_index_by_id.get(&thought_id)
            && let Some(item) = self.items.get_mut(idx)
        {
            if item.tool_status != "completed" {
                item.tool_status = "completed".to_string();
                ops.push(ListOp::Remeasure(idx..idx + 1));
            }
            return;
        }
        for children in self.collapsed_groups.values_mut() {
            if let Some(item) = children.iter_mut().find(|c| c.tool_id == thought_id) {
                item.tool_status = "completed".to_string();
                break;
            }
        }
    }

    pub(super) fn push_item_into_active_tool_group(
        &mut self,
        cat: &str,
        mut new_item: ChatBlockItem,
        ops: &mut Vec<ListOp>,
    ) {
        let tool_id = new_item.tool_id.clone();
        if let Some(gid) = self.active_group_id {
            new_item.group_id = gid;
            self.bump_group_count(cat);
            let updated_title = self.format_group_title();

            if let Some(header_idx) = self.active_group_header_idx
                && let Some(header) = self.items.get_mut(header_idx)
            {
                header.tool_title = updated_title;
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
            self.active_group_counts.clear();
            self.bump_group_count(cat);
            let group_title = self.format_group_title();

            let header_id = self.alloc_id();
            let header = ChatBlockItem {
                id: header_id,
                kind: BlockKind::ToolGroup,
                turn_id: self.current_turn_id,
                group_id: gid,
                author: AuthorRole::Agent,
                is_first_in_turn: false,
                is_last_in_turn: false,
                markdown: String::new(),
                raw_text: group_title.clone(),
                code_lang: String::new(),
                tool_id: String::new(),
                tool_title: group_title,
                tool_status: String::new(),
                tool_detail: String::new(),
                tool_diffs: Vec::new(),
                plan_lines: Vec::new(),
                image: None,
                image_size: None,
                image_data: None,
                edited_files: None,
                checkpoint: None,
                expanded: false,
            };
            let header_idx = self.push_block(header, ops);
            self.active_group_header_idx = Some(header_idx);

            new_item.group_id = gid;
            self.collapsed_groups.insert(gid, vec![new_item]);
        }
    }

    pub fn finish_acp_turn(&mut self, status_text: impl Into<String>) -> Vec<ListOp> {
        let mut ops = Vec::new();
        self.finish_active_thought(&mut ops);
        self.loading_placeholder_idx = None;
        while let Some(loading_idx) = self
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::Loading)
        {
            let removed_turn = self.items[loading_idx].turn_id;
            self.items.remove(loading_idx);
            ops.push(ListOp::Splice {
                range: loading_idx..loading_idx + 1,
                count: 0,
            });
            if loading_idx > 0
                && loading_idx <= self.items.len()
                && self.items[loading_idx - 1].turn_id == removed_turn
            {
                self.items[loading_idx - 1].is_last_in_turn = true;
                ops.push(ListOp::Remeasure((loading_idx - 1)..loading_idx));
            }
        }
        self.rebuild_tool_and_group_indices();
        self.is_streaming = false;
        self.status_text = status_text.into();
        self.reset_turn_streaming_state();
        ops
    }

    pub(super) fn reset_turn_streaming_state(&mut self) {
        self.active_msg_key = None;
        self.active_msg_start_idx = None;
        self.active_msg_len = 0;
        self.active_markdown_buf.clear();
        self.active_thought_id = None;
        self.active_thought_msg_key = None;
        self.active_thought_buf.clear();
        self.active_plan_idx = None;
        self.loading_placeholder_idx = None;
        self.clear_active_tool_group();
    }

    pub(super) fn begin_turn(&mut self, role: AuthorRole) {
        if self.current_turn_id == 0 || self.current_turn_role.as_ref() != Some(&role) {
            self.current_turn_id = self.next_turn_id;
            self.next_turn_id += 1;
            self.current_turn_role = Some(role);
            self.reset_turn_streaming_state();
        }
    }

    pub(super) fn push_block(&mut self, mut item: ChatBlockItem, ops: &mut Vec<ListOp>) -> usize {
        if item.kind != BlockKind::Loading {
            let loading_idx = self
                .loading_placeholder_idx
                .take()
                .filter(|&idx| {
                    self.items
                        .get(idx)
                        .is_some_and(|b| b.kind == BlockKind::Loading && b.turn_id == item.turn_id)
                })
                .or_else(|| {
                    self.items
                        .iter()
                        .rposition(|b| b.kind == BlockKind::Loading && b.turn_id == item.turn_id)
                });
            if let Some(loading_idx) = loading_idx {
                let is_edited_files = item.kind == BlockKind::EditedFiles;
                item.is_first_in_turn = true;
                item.is_last_in_turn = true;
                self.items[loading_idx] = item;
                if !is_edited_files
                    && loading_idx > 0
                    && self.items[loading_idx - 1].turn_id == self.items[loading_idx].turn_id
                    && self.items[loading_idx - 1].kind == BlockKind::EditedFiles
                {
                    let card_idx = loading_idx - 1;
                    self.items.swap(card_idx, loading_idx);
                    self.recompute_turn_boundaries();
                    self.rebuild_tool_and_group_indices();
                    ops.push(ListOp::Remeasure(card_idx..loading_idx + 1));
                    return card_idx;
                }
                self.recompute_turn_boundaries();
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
        if item.kind != BlockKind::EditedFiles
            && has_turn_items
            && self
                .items
                .last()
                .is_some_and(|prev| prev.turn_id == turn_id && prev.kind == BlockKind::EditedFiles)
        {
            let card_idx = self.items.len() - 1;
            item.is_first_in_turn = false;
            item.is_last_in_turn = false;
            self.items.insert(card_idx, item);
            self.recompute_turn_boundaries();
            self.rebuild_tool_and_group_indices();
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

        for (idx, item) in self.items.iter_mut().enumerate().rev() {
            if item.kind == BlockKind::ToolCall
                && item.code_lang == "Edit"
                && item.tool_diffs.is_empty()
                && paths_match_loose(&item.tool_title, path)
            {
                self.pending_edit_snapshots.remove(&item.tool_id);
                item.tool_diffs = vec![diff];
                ops.push(ListOp::Remeasure(idx..idx + 1));
                return ops;
            }
        }
        for children in self.collapsed_groups.values_mut() {
            for item in children.iter_mut().rev() {
                if item.code_lang == "Edit"
                    && item.tool_diffs.is_empty()
                    && paths_match_loose(&item.tool_title, path)
                {
                    self.pending_edit_snapshots.remove(&item.tool_id);
                    item.tool_diffs = vec![diff];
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
        if let Some(&idx) = self.tool_index_by_id.get(tool_id)
            && let Some(item) = self.items.get_mut(idx)
            && apply_snapshot_diff(item, path, old_text.clone(), new_text.clone())
        {
            ops.push(ListOp::Remeasure(idx..idx + 1));
            return ops;
        }
        if let Some(item) = self
            .collapsed_groups
            .values_mut()
            .find_map(|children| children.iter_mut().find(|c| c.tool_id == tool_id))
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

    pub fn apply_acp_notification(&mut self, notif: SessionNotification) -> Vec<ListOp> {
        let mut ops = Vec::new();
        match notif.update {
            SessionUpdate::UserMessageChunk(chunk) => {
                if let ContentBlock::Image(img) = &chunk.content {
                    self.finish_active_thought(&mut ops);
                    self.begin_turn(AuthorRole::User);
                    self.clear_active_tool_group();
                    let item = self.make_image_block(AuthorRole::User, &img.data, &img.mime_type);
                    self.push_block(item, &mut ops);
                } else {
                    let raw = extract_text_from_block(&chunk.content);
                    let text = strip_injected_system_instructions(&raw);
                    if text.trim().is_empty() {
                        return ops;
                    }
                    self.finish_active_thought(&mut ops);
                    self.begin_turn(AuthorRole::User);
                    self.clear_active_tool_group();
                    for block in split_markdown_blocks(&text) {
                        let item = self.make_text_block(AuthorRole::User, block);
                        self.push_block(item, &mut ops);
                    }
                }
            }
            SessionUpdate::AgentThoughtChunk(chunk) => {
                self.begin_turn(AuthorRole::Agent);
                self.active_msg_key = None;
                self.active_msg_start_idx = None;
                self.active_msg_len = 0;
                self.active_markdown_buf.clear();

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

                let text = extract_text_from_block(&chunk.content);
                self.active_thought_buf.push_str(&text);
                if self.active_thought_id.is_none() && self.active_thought_buf.trim().is_empty() {
                    return ops;
                }

                let title = thought_title_from_buf(&self.active_thought_buf);
                let detail = self.active_thought_buf.trim().to_string();
                let raw_text = format!("Think — {title}\n{detail}");

                if let Some(thought_id) = self.active_thought_id.clone() {
                    if let Some(&idx) = self.tool_index_by_id.get(&thought_id)
                        && let Some(item) = self.items.get_mut(idx)
                    {
                        item.tool_title = title;
                        item.tool_detail = detail;
                        item.raw_text = raw_text;
                        ops.push(ListOp::Remeasure(idx..idx + 1));
                    } else {
                        for children in self.collapsed_groups.values_mut() {
                            if let Some(item) =
                                children.iter_mut().find(|c| c.tool_id == thought_id)
                            {
                                item.tool_title = title;
                                item.tool_detail = detail;
                                item.raw_text = raw_text;
                                break;
                            }
                        }
                    }
                } else {
                    self.next_thought_seq += 1;
                    let thought_id = format!("__aera_thought_{}", self.next_thought_seq);
                    let id = self.alloc_id();
                    let new_item = ChatBlockItem {
                        id,
                        kind: BlockKind::ToolCall,
                        turn_id: self.current_turn_id,
                        group_id: 0,
                        author: AuthorRole::Agent,
                        is_first_in_turn: false,
                        is_last_in_turn: true,
                        markdown: String::new(),
                        raw_text,
                        code_lang: "Think".to_string(),
                        tool_id: thought_id.clone(),
                        tool_title: title,
                        tool_status: "in_progress".to_string(),
                        tool_detail: detail,
                        tool_diffs: Vec::new(),
                        plan_lines: Vec::new(),
                        image: None,
                        image_size: None,
                        image_data: None,
                        edited_files: None,
                        checkpoint: None,
                        expanded: false,
                    };
                    self.push_item_into_active_tool_group("think", new_item, &mut ops);
                    self.active_thought_id = Some(thought_id);
                }
            }
            SessionUpdate::AgentMessageChunk(chunk) => {
                self.finish_active_thought(&mut ops);
                self.begin_turn(AuthorRole::Agent);
                self.clear_active_tool_group();
                if let ContentBlock::Image(img) = &chunk.content {
                    self.active_msg_key = None;
                    self.active_msg_start_idx = None;
                    self.active_msg_len = 0;
                    self.active_markdown_buf.clear();
                    let item = self.make_image_block(AuthorRole::Agent, &img.data, &img.mime_type);
                    self.push_block(item, &mut ops);
                    return ops;
                }
                let text = extract_text_from_block(&chunk.content);
                let msg_key = chunk.message_id.as_ref().map_or_else(
                    || format!("turn-{}", self.current_turn_id),
                    |id| id.0.to_string(),
                );

                if self.active_msg_key.as_deref() != Some(msg_key.as_str()) {
                    self.active_msg_key = Some(msg_key);
                    self.active_msg_start_idx = None;
                    self.active_msg_len = 0;
                    self.active_markdown_buf.clear();
                }

                self.active_markdown_buf.push_str(&text);
                let parsed = split_markdown_blocks(&self.active_markdown_buf);
                if parsed.is_empty() {
                    return ops;
                }

                let mut start_idx = self.active_msg_start_idx;
                let overlap = if start_idx.is_some() {
                    self.active_msg_len.min(parsed.len())
                } else {
                    0
                };

                if let Some(base_idx) = start_idx {
                    for (offset, block) in parsed.iter().enumerate().take(overlap) {
                        let idx = base_idx + offset;
                        let mut item = self.make_text_block(AuthorRole::Agent, block.clone());
                        if let Some(existing) = self.items.get(idx) {
                            item.id = existing.id;
                            item.is_first_in_turn = existing.is_first_in_turn;
                            item.is_last_in_turn =
                                offset + 1 == parsed.len() && idx + 1 == self.items.len();
                        }
                        if idx < self.items.len() {
                            self.items[idx] = item;
                            ops.push(ListOp::Remeasure(idx..idx + 1));
                        }
                    }
                }

                for block in parsed.iter().skip(overlap) {
                    let item = self.make_text_block(AuthorRole::Agent, block.clone());
                    let pushed_idx = self.push_block(item, &mut ops);
                    if start_idx.is_none() {
                        start_idx = Some(pushed_idx);
                    }
                }
                self.active_msg_start_idx = start_idx;
                self.active_msg_len = parsed.len();
            }
            SessionUpdate::ToolCall(tc) => {
                self.finish_active_thought(&mut ops);
                self.begin_turn(AuthorRole::Agent);
                self.active_msg_key = None;
                self.active_msg_start_idx = None;
                self.active_msg_len = 0;
                self.active_markdown_buf.clear();

                let tool_id = tc.tool_call_id.0.to_string();
                let badge = tool_kind_badge(tc.kind).to_string();
                let cat = tool_kind_group_label(tc.kind).to_string();
                let status = tool_status_str(tc.status).to_string();
                let detail = format_tool_detail(
                    &tc.content,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                let mut tool_diffs = extract_tool_diffs(
                    &tc.content,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                let resolved_title = resolve_tool_title(
                    &badge,
                    &tc.title,
                    &tc.locations,
                    tc.raw_input.as_ref(),
                    tc.raw_output.as_ref(),
                );
                if badge == "Edit" && tool_diffs.is_empty() {
                    if let Some(pos) = self
                        .pending_fs_writes
                        .iter()
                        .rposition(|(p, _, _)| paths_match_loose(&resolved_title, p))
                    {
                        let (path, old_text, new_text) = self.pending_fs_writes.remove(pos);
                        tool_diffs.push(ToolDiff::new(path, old_text, new_text));
                    } else if status != "completed"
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

                let new_item = ChatBlockItem {
                    id,
                    kind: BlockKind::ToolCall,
                    turn_id: self.current_turn_id,
                    group_id: 0,
                    author: AuthorRole::Agent,
                    is_first_in_turn: false,
                    is_last_in_turn: true,
                    markdown: String::new(),
                    raw_text: format!("{badge} — {resolved_title}\n{detail}"),
                    code_lang: badge,
                    tool_id,
                    tool_title: resolved_title,
                    tool_status: status,
                    tool_detail: detail,
                    tool_diffs,
                    plan_lines: Vec::new(),
                    image: None,
                    image_size: None,
                    image_data: None,
                    edited_files: None,
                    checkpoint: None,
                    expanded: false,
                };

                self.push_item_into_active_tool_group(&cat, new_item, &mut ops);
            }
            SessionUpdate::ToolCallUpdate(update) => {
                let tool_id = update.tool_call_id.0.to_string();
                let completed = matches!(update.fields.status, Some(ToolCallStatus::Completed));
                if let Some(&idx) = self.tool_index_by_id.get(&tool_id)
                    && let Some(item) = self.items.get_mut(idx)
                {
                    apply_tool_update_fields(item, update.fields);
                    if completed {
                        if item.tool_diffs.is_empty()
                            && let Some(slot) = self.pending_edit_snapshots.get(&tool_id)
                        {
                            self.pending_snapshot_ops
                                .push(PendingSnapshotOp::CaptureAfter {
                                    tool_id: tool_id.clone(),
                                    path: slot.path().to_path_buf(),
                                });
                        } else {
                            self.pending_edit_snapshots.remove(&tool_id);
                        }
                    }
                    ops.push(ListOp::Remeasure(idx..idx + 1));
                    return ops;
                }
                for children in self.collapsed_groups.values_mut() {
                    if let Some(item) = children.iter_mut().find(|c| c.tool_id == tool_id) {
                        apply_tool_update_fields(item, update.fields);
                        if completed {
                            if item.tool_diffs.is_empty()
                                && let Some(slot) = self.pending_edit_snapshots.get(&tool_id)
                            {
                                self.pending_snapshot_ops
                                    .push(PendingSnapshotOp::CaptureAfter {
                                        tool_id: tool_id.clone(),
                                        path: slot.path().to_path_buf(),
                                    });
                            } else {
                                self.pending_edit_snapshots.remove(&tool_id);
                            }
                        }
                        break;
                    }
                }
            }
            SessionUpdate::Plan(plan) => {
                self.finish_active_thought(&mut ops);
                self.begin_turn(AuthorRole::Agent);
                self.clear_active_tool_group();
                self.active_msg_key = None;
                self.active_msg_start_idx = None;
                self.active_msg_len = 0;
                self.active_markdown_buf.clear();

                let all_done = !plan.entries.is_empty()
                    && plan
                        .entries
                        .iter()
                        .all(|e| matches!(e.status, PlanEntryStatus::Completed));

                let mut plan_lines = Vec::with_capacity(plan.entries.len());
                let mut raw_lines = Vec::with_capacity(plan.entries.len());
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
                    raw_lines.push(format!("{mark} {}", entry.content));
                }

                let raw = raw_lines.join("\n");
                let status = if all_done { "completed" } else { "in_progress" };

                if let Some(idx) = self.active_plan_idx {
                    if let Some(item) = self.items.get_mut(idx) {
                        item.plan_lines = plan_lines;
                        item.raw_text = raw;
                        item.tool_status = status.to_string();
                        ops.push(ListOp::Remeasure(idx..idx + 1));
                    }
                } else {
                    let id = self.alloc_id();
                    let item = ChatBlockItem {
                        id,
                        kind: BlockKind::Plan,
                        turn_id: self.current_turn_id,
                        group_id: 0,
                        author: AuthorRole::Agent,
                        is_first_in_turn: false,
                        is_last_in_turn: true,
                        markdown: String::new(),
                        raw_text: raw,
                        code_lang: "Plan".to_string(),
                        tool_id: String::new(),
                        tool_title: "Execution Plan".to_string(),
                        tool_status: status.to_string(),
                        tool_detail: String::new(),
                        tool_diffs: Vec::new(),
                        plan_lines,
                        image: None,
                        image_size: None,
                        image_data: None,
                        edited_files: None,
                        checkpoint: None,
                        expanded: true,
                    };
                    let idx = self.push_block(item, &mut ops);
                    self.active_plan_idx = Some(idx);
                }

                if all_done && self.is_streaming {
                    self.is_streaming = false;
                    self.status_text = format!("Mock ACP v1 · {} blocks", self.items.len());
                }
            }
            SessionUpdate::UsageUpdate(usage) if usage.size > 0 => {
                self.context_usage = Some(ContextUsage {
                    used: usage.used,
                    total: usage.size,
                });
            }
            _ => {}
        }
        ops
    }
}

fn thought_title_from_buf(buf: &str) -> String {
    let trimmed = buf.trim();
    let first_line = trimmed
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    if first_line.is_empty() {
        return "Thought Process".to_string();
    }
    first_line
        .strip_prefix("**")
        .and_then(|s| s.strip_suffix("**"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(first_line)
        .to_string()
}
