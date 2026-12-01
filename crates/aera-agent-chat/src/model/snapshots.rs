use super::{
    AuthorRole, BlockKind, ChatBlockItem, ChatSessionModel, ListOp, SavedEditedFilesTurn,
    SavedUserCheckpoint, SavedUserTurnImages, ToolDiff, decode_persisted_image,
    strip_injected_system_instructions,
};

impl ChatSessionModel {
    pub fn serialize_items(&self) -> String {
        let persistable: Vec<&ChatBlockItem> = self
            .items
            .iter()
            .filter(|item| item.kind != BlockKind::Loading)
            .collect();
        serde_json::to_string(&persistable).unwrap_or_else(|_| "[]".to_string())
    }

    pub fn restore_items(&mut self, json: &str) -> ListOp {
        let Ok(mut items) = serde_json::from_str::<Vec<ChatBlockItem>>(json) else {
            return ListOp::Reset(self.items.len());
        };
        items.retain_mut(|item| {
            if item.kind == BlockKind::Loading {
                return false;
            }
            if item.author == AuthorRole::User && item.kind == BlockKind::Text {
                item.markdown = strip_injected_system_instructions(&item.markdown);
                item.raw_text = strip_injected_system_instructions(&item.raw_text);
                if item.markdown.trim().is_empty() && item.raw_text.trim().is_empty() {
                    return false;
                }
            }
            true
        });
        let mut max_id = 0u64;
        let mut max_turn = 0i32;
        let mut max_group = 0i32;
        for item in &mut items {
            max_id = max_id.max(item.id);
            max_turn = max_turn.max(item.turn_id);
            max_group = max_group.max(item.group_id);
            if item.kind == BlockKind::Image
                && item.image.is_none()
                && let Some(ref persisted) = item.image_data
            {
                let (decoded, measured) =
                    decode_persisted_image(&persisted.data, &persisted.mime_type);
                item.image = decoded;
                if item.image_size.is_none() {
                    item.image_size = measured;
                }
            }
            for line in &mut item.plan_lines {
                line.mark = if line.done {
                    "✓"
                } else if line.in_progress {
                    "●"
                } else {
                    "○"
                };
            }
            for diff in &mut item.tool_diffs {
                diff.backfill_line_counts();
            }
        }
        self.items = items;
        self.recompute_turn_boundaries();
        self.next_item_id = max_id + 1;
        self.next_turn_id = max_turn + 1;
        self.next_group_id = max_group + 1;
        self.next_thought_seq = self
            .items
            .iter()
            .filter_map(|i| {
                i.tool_id
                    .strip_prefix("__aera_thought_")
                    .and_then(|s| s.parse::<u64>().ok())
            })
            .max()
            .unwrap_or(0);
        self.is_streaming = false;
        self.loading_placeholder_idx = None;
        ListOp::Reset(self.items.len())
    }

    pub fn tool_diffs_snapshot(&self) -> Vec<Vec<ToolDiff>> {
        let mut out = Vec::new();
        for item in &self.items {
            if item.kind == BlockKind::ToolCall && item.code_lang == "Edit" {
                out.push(item.tool_diffs.clone());
            } else if item.kind == BlockKind::ToolGroup
                && let Some(children) = self.collapsed_groups.get(&item.group_id)
            {
                for child in children {
                    if child.kind == BlockKind::ToolCall && child.code_lang == "Edit" {
                        out.push(child.tool_diffs.clone());
                    }
                }
            }
        }
        out
    }

    pub fn restore_tool_diffs(&mut self, saved: &[Vec<ToolDiff>]) {
        if saved.is_empty() {
            return;
        }
        let mut ix = 0usize;
        for item in &mut self.items {
            if item.kind == BlockKind::ToolCall && item.code_lang == "Edit" {
                if let Some(diffs) = saved.get(ix)
                    && item.tool_diffs.is_empty()
                    && !diffs.is_empty()
                {
                    item.tool_diffs.clone_from(diffs);
                }
                ix += 1;
            } else if item.kind == BlockKind::ToolGroup
                && let Some(children) = self.collapsed_groups.get_mut(&item.group_id)
            {
                for child in children {
                    if child.kind == BlockKind::ToolCall && child.code_lang == "Edit" {
                        if let Some(diffs) = saved.get(ix)
                            && child.tool_diffs.is_empty()
                            && !diffs.is_empty()
                        {
                            child.tool_diffs.clone_from(diffs);
                        }
                        ix += 1;
                    }
                }
            }
        }
    }

    pub fn user_images_snapshot(&self) -> Vec<SavedUserTurnImages> {
        let mut turns = Vec::new();
        let mut idx = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author.clone();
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
                if item.kind == BlockKind::Image {
                    if item.image.is_some() || item.image_data.is_some() {
                        if first_image_pos.is_none() {
                            first_image_pos = Some(pos);
                        }
                        images.push(item.clone());
                    }
                } else {
                    let trimmed = item.raw_text.trim();
                    if !trimmed.is_empty() {
                        if first_text_pos.is_none() {
                            first_text_pos = Some(pos);
                        }
                        text_parts.push(trimmed.to_string());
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
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_images = slice.iter().any(|b| b.kind == BlockKind::Image);
            let text_signature = slice
                .iter()
                .filter(|b| b.kind != BlockKind::Image)
                .map(|b| b.raw_text.trim())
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

        // Build list of insertions `(insert_idx, turn_id, images)` and apply from back to front.
        let mut insertions: Vec<(usize, i32, Vec<ChatBlockItem>)> = Vec::new();
        for (s_ix, saved) in saved_turns.iter().enumerate() {
            if saved.images.is_empty() {
                continue;
            }
            if let Some(r_ix) = saved_to_replayed[s_ix] {
                let target = &replayed[r_ix];
                if target.has_images {
                    continue;
                }
                let insert_idx = if saved.insert_before_text {
                    target.start_idx
                } else {
                    target.end_idx
                };
                insertions.push((insert_idx, target.turn_id, saved.images.clone()));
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
                insertions.push((insert_idx, turn_id, saved.images.clone()));
            }
        }

        if insertions.is_empty() {
            return;
        }

        // Stable sort descending by `insert_idx` so splicing back-to-front preserves indices.
        insertions.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (insert_idx, turn_id, mut imgs) in insertions {
            for img_item in &mut imgs {
                img_item.id = self.alloc_id();
                img_item.turn_id = turn_id;
                if img_item.image.is_none()
                    && let Some(ref persisted) = img_item.image_data
                {
                    let (decoded, measured) =
                        decode_persisted_image(&persisted.data, &persisted.mime_type);
                    img_item.image = decoded;
                    if img_item.image_size.is_none() {
                        img_item.image_size = measured;
                    }
                }
            }
            self.items.splice(insert_idx..insert_idx, imgs);
        }

        self.recompute_turn_boundaries();
        self.rebuild_tool_and_group_indices();
    }

    pub fn upsert_edited_files_for_turn(
        &mut self,
        turn_id: i32,
        summary: crate::turn_diff::EditedFilesSummary,
    ) -> Vec<ListOp> {
        if summary.files.is_empty() {
            return self.remove_edited_files_for_turn(turn_id);
        }
        if let Some(existing_idx) = self
            .items
            .iter()
            .position(|b| b.turn_id == turn_id && b.kind == BlockKind::EditedFiles)
        {
            if self.items[existing_idx]
                .edited_files
                .as_ref()
                .is_some_and(|s| s.is_reverted || s == &summary)
            {
                return Vec::new();
            }
            self.items[existing_idx].edited_files = Some(summary);
            self.metadata_revision = self.metadata_revision.wrapping_add(1);
            return vec![ListOp::Remeasure(existing_idx..existing_idx + 1)];
        }

        let Some(first_ix) = self.items.iter().position(|b| b.turn_id == turn_id) else {
            return Vec::new();
        };
        let mut end_ix = first_ix + 1;
        while end_ix < self.items.len() && self.items[end_ix].turn_id == turn_id {
            end_ix += 1;
        }
        let insert_idx = if self.items[end_ix - 1].kind == BlockKind::Loading {
            end_ix - 1
        } else {
            end_ix
        };

        let id = self.alloc_id();
        let item = ChatBlockItem {
            id,
            kind: BlockKind::EditedFiles,
            turn_id,
            group_id: 0,
            author: AuthorRole::Agent,
            is_first_in_turn: false,
            is_last_in_turn: false,
            markdown: String::new(),
            raw_text: String::new(),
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
            edited_files: Some(summary),
            checkpoint: None,
            expanded: false,
        };
        self.items.insert(insert_idx, item);
        self.recompute_turn_boundaries();
        self.rebuild_tool_and_group_indices();
        self.loading_placeholder_idx = self
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::Loading);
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
            .position(|b| b.turn_id == turn_id && b.kind == BlockKind::EditedFiles)
        else {
            return Vec::new();
        };
        if self.items[idx]
            .edited_files
            .as_ref()
            .is_some_and(|s| s.is_reverted)
        {
            return Vec::new();
        }
        self.items.remove(idx);
        self.recompute_turn_boundaries();
        self.rebuild_tool_and_group_indices();
        self.loading_placeholder_idx = self
            .items
            .iter()
            .rposition(|b| b.kind == BlockKind::Loading);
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
            .position(|b| b.id == item_id && b.kind == BlockKind::EditedFiles)
        else {
            return Vec::new();
        };
        self.items[idx].edited_files = Some(summary);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);
        vec![ListOp::Remeasure(idx..idx + 1)]
    }

    pub fn edited_files_snapshot(&self) -> Vec<SavedEditedFilesTurn> {
        let mut out = Vec::new();
        let mut idx = 0usize;
        let mut assistant_index = 0usize;
        while idx < self.items.len() {
            let turn_id = self.items[idx].turn_id;
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::Agent {
                continue;
            }
            let slice = &self.items[start..idx];
            if let Some(summary) = slice
                .iter()
                .find(|b| b.kind == BlockKind::EditedFiles)
                .and_then(|b| b.edited_files.clone())
            {
                let text_signature = slice
                    .iter()
                    .filter(|b| !matches!(b.kind, BlockKind::EditedFiles | BlockKind::Loading))
                    .map(|b| b.raw_text.trim())
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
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
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::Agent {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_card = slice.iter().any(|b| b.kind == BlockKind::EditedFiles);
            let text_signature = slice
                .iter()
                .filter(|b| !matches!(b.kind, BlockKind::EditedFiles | BlockKind::Loading))
                .map(|b| b.raw_text.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join("\n");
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
        self.items
            .iter()
            .find(|b| {
                b.turn_id == turn_id && b.author == AuthorRole::User && b.checkpoint.is_some()
            })
            .and_then(|b| b.checkpoint.as_ref())
    }

    pub fn set_checkpoint_for_turn(
        &mut self,
        turn_id: i32,
        checkpoint: crate::turn_diff::TurnCheckpoint,
    ) -> Vec<ListOp> {
        let Some(idx) = self
            .items
            .iter()
            .position(|b| b.turn_id == turn_id && b.author == AuthorRole::User)
        else {
            return Vec::new();
        };
        self.items[idx].checkpoint = Some(checkpoint);
        self.metadata_revision = self.metadata_revision.wrapping_add(1);
        vec![ListOp::Remeasure(idx..idx + 1)]
    }

    pub fn set_checkpoint_reverted_after_turn(
        &mut self,
        user_turn_id: i32,
        reverted: bool,
    ) -> Vec<ListOp> {
        let Some(user_idx) = self
            .items
            .iter()
            .position(|b| b.turn_id == user_turn_id && b.author == AuthorRole::User)
        else {
            return Vec::new();
        };
        let mut ops = Vec::new();
        let mut changed = false;
        for (idx, item) in self.items.iter_mut().enumerate().skip(user_idx + 1) {
            if item.kind == BlockKind::EditedFiles
                && let Some(summary) = item.edited_files.as_mut()
                && summary.checkpoint_reverted != reverted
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
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            if let Some(cp) = slice.iter().find_map(|b| b.checkpoint.clone()) {
                let text_signature = slice
                    .iter()
                    .filter(|b| b.kind != BlockKind::Image)
                    .map(|b| b.raw_text.trim())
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
            let author = self.items[idx].author.clone();
            let start = idx;
            while idx < self.items.len() && self.items[idx].turn_id == turn_id {
                idx += 1;
            }
            if author != AuthorRole::User {
                continue;
            }
            let slice = &self.items[start..idx];
            let has_cp = slice.iter().any(|b| b.checkpoint.is_some());
            let text_signature = slice
                .iter()
                .filter(|b| b.kind != BlockKind::Image)
                .map(|b| b.raw_text.trim())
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

    pub fn expanded_state_snapshot(&self) -> (Vec<i32>, Vec<String>) {
        let mut groups = Vec::new();
        let mut tools = Vec::new();
        for item in &self.items {
            if item.kind == BlockKind::ToolGroup && item.expanded {
                groups.push(item.group_id);
            } else if item.kind == BlockKind::ToolCall && item.expanded && !item.tool_id.is_empty()
            {
                tools.push(item.tool_id.clone());
            }
        }
        for children in self.collapsed_groups.values() {
            for item in children {
                if item.expanded && !item.tool_id.is_empty() {
                    tools.push(item.tool_id.clone());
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
                if self.items[idx].kind == BlockKind::ToolGroup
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
                if item.kind == BlockKind::ToolCall
                    && !item.expanded
                    && tools.iter().any(|id| id == &item.tool_id)
                {
                    item.expanded = true;
                    ops.push(ListOp::Remeasure(idx..idx + 1));
                }
            }
            for children in self.collapsed_groups.values_mut() {
                for item in children.iter_mut() {
                    if tools.iter().any(|id| id == &item.tool_id) {
                        item.expanded = true;
                    }
                }
            }
        }
        ops
    }
}
