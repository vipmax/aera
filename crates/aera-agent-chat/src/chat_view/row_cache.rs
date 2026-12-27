use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;

use gpui::{
    AnyElement, App, Bounds, Context, Element, ElementId, Entity, GlobalElementId,
    InspectorElementId, LayoutId, Pixels, Render, SharedString, StyleRefinement, Styled as _,
    WeakEntity, Window, div, prelude::*, px,
};

use crate::blocks_ui::{AuraState, item_uses_mermaid};
use crate::chat_list::ChatListItemMetrics;
use crate::chat_search::ChatSearchResults;
use crate::chat_view::{ChatView, StickyAvatarState};
use crate::model::{AuthorRole, BlockKind, BlockPayload, ChatBlockItem, ToolStatus};
use crate::selection::{ActiveCaret, RenderedTextBlock, ResolvedSelection};

const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0100_0000_01b3;
const MAX_CACHED_ROW_SLOTS: usize = 128;

#[derive(Default)]
struct U64FastHasher(u64);

impl Hasher for U64FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.wrapping_mul(FNV_PRIME) ^ u64::from(b);
        }
    }

    #[inline]
    fn write_u64(&mut self, val: u64) {
        self.0 = val.wrapping_mul(0x9e37_79b9_7f4a_7c15);
    }
}

type RowSlotMap = HashMap<u64, CachedRowSlot, BuildHasherDefault<U64FastHasher>>;

#[inline]
fn mix_u64(hash: &mut u64, val: u64) {
    *hash ^= val;
    *hash = hash.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(27);
}

#[inline]
fn hash_u64(hash: &mut u64, val: u64) {
    mix_u64(hash, val);
}

#[inline]
fn hash_usize(hash: &mut u64, val: usize) {
    mix_u64(hash, val as u64);
}

#[inline]
fn hash_str_identity(hash: &mut u64, s: &str) {
    mix_u64(hash, s.as_ptr() as usize as u64);
    mix_u64(hash, s.len() as u64);
}

#[inline]
fn hash_bool(hash: &mut u64, val: bool) {
    mix_u64(hash, u64::from(val));
}

#[inline]
fn hash_str_bytes(hash: &mut u64, s: &str) {
    mix_u64(hash, s.len() as u64);
    for chunk in s.as_bytes().chunks(8) {
        let mut buf = [0u8; 8];
        buf[..chunk.len()].copy_from_slice(chunk);
        mix_u64(hash, u64::from_le_bytes(buf));
    }
}

pub(crate) fn item_replay_signature(item: &ChatBlockItem) -> u64 {
    let mut h = FNV_OFFSET_BASIS;
    let flags = u64::from(item.author == AuthorRole::Agent)
        | (u64::from(item.is_first_in_turn) << 1)
        | (u64::from(item.is_last_in_turn) << 2)
        | (u64::from(item.expanded) << 3);
    hash_u64(&mut h, flags);
    match &item.payload {
        BlockPayload::Text {
            kind,
            markdown,
            raw_override,
        } => {
            hash_u64(&mut h, 1);
            hash_u64(&mut h, *kind as u64);
            hash_str_bytes(&mut h, markdown);
            if let Some(raw) = raw_override {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, raw);
            } else {
                hash_bool(&mut h, false);
            }
        }
        BlockPayload::Code(cb) => {
            hash_u64(&mut h, 2);
            hash_bool(&mut h, cb.fence_closed);
            hash_str_bytes(&mut h, &cb.lang);
            hash_str_bytes(&mut h, &cb.code);
        }
        BlockPayload::ToolGroup {
            title,
            elapsed_secs,
        } => {
            hash_u64(&mut h, 3);
            hash_str_bytes(&mut h, title);
            hash_u64(&mut h, u64::from(elapsed_secs.unwrap_or(0)));
        }
        BlockPayload::ToolCall(tc) => {
            hash_u64(&mut h, 4);
            hash_str_bytes(&mut h, &tc.tool_id);
            hash_u64(&mut h, tc.badge as u64);
            hash_u64(&mut h, tc.status as u64);
            hash_str_bytes(&mut h, &tc.title);
            hash_str_bytes(&mut h, &tc.detail);
            hash_usize(&mut h, tc.diffs.len());
        }
        BlockPayload::Thought(th) => {
            hash_u64(&mut h, 5);
            hash_str_bytes(&mut h, &th.title);
            hash_str_bytes(&mut h, &th.detail);
        }
        BlockPayload::Plan(pl) => {
            hash_u64(&mut h, 6);
            hash_u64(&mut h, pl.status as u64);
            hash_usize(&mut h, pl.lines.len());
            for l in &pl.lines {
                hash_bool(&mut h, l.done);
                hash_bool(&mut h, l.in_progress);
                hash_str_bytes(&mut h, &l.text);
            }
        }
        BlockPayload::Image(img) => {
            hash_u64(&mut h, 7);
            if let Some((w, ht)) = img.size {
                hash_bool(&mut h, true);
                hash_u64(&mut h, u64::from(w));
                hash_u64(&mut h, u64::from(ht));
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(uri) = img.source_uri.as_deref() {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, uri);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(alt) = img.alt.as_deref() {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, alt);
            } else {
                hash_bool(&mut h, false);
            }
            hash_u64(&mut h, u64::from(img.zoom.map_or(u32::MAX, f32::to_bits)));
        }
        BlockPayload::Files(files) => {
            hash_u64(&mut h, 13);
            hash_usize(&mut h, files.files.len());
            for f in &files.files {
                hash_str_bytes(&mut h, &f.path);
                hash_str_bytes(&mut h, &f.name);
                hash_bool(&mut h, f.is_dir);
            }
        }
        BlockPayload::EditedFiles(ef) => {
            hash_u64(&mut h, 8);
            hash_usize(&mut h, ef.files.len());
            hash_bool(&mut h, ef.is_reverted);
            hash_bool(&mut h, ef.checkpoint_reverted);
            hash_bool(&mut h, ef.can_undo_or_redo());
            for f in &ef.files {
                hash_str_bytes(&mut h, &f.path);
                hash_u64(&mut h, f.additions as u64);
                hash_u64(&mut h, f.deletions as u64);
            }
        }
        BlockPayload::ThematicBreak => hash_u64(&mut h, 9),
        BlockPayload::Loading => hash_u64(&mut h, 10),
        BlockPayload::SubagentCard(card) => {
            hash_u64(&mut h, 11);
            hash_str_bytes(&mut h, &card.session_id);
            hash_str_bytes(&mut h, &card.title);
            if let Some(desc) = &card.description {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, desc);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(model) = &card.model_label {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, model);
            } else {
                hash_bool(&mut h, false);
            }
            hash_str_bytes(&mut h, card.state.short_label());
            hash_bool(&mut h, card.can_cancel);
            hash_bool(&mut h, card.has_pending_approval);
            hash_usize(&mut h, card.tool_count);
            if let Some(act) = &card.latest_activity {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, act);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(err) = card.state.error_message() {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, err);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(cwd) = &card.cwd {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, cwd);
            } else {
                hash_bool(&mut h, false);
            }
        }
        BlockPayload::SessionMessage(msg) => {
            hash_u64(&mut h, 12);
            hash_str_bytes(&mut h, &msg.message_id);
            hash_bool(&mut h, msg.is_outgoing);
            if let Some(sid) = &msg.sender_session_id {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, sid);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(sid) = &msg.recipient_session_id {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, sid);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(lbl) = &msg.sender_label {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, lbl);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(lbl) = &msg.recipient_label {
                hash_bool(&mut h, true);
                hash_str_bytes(&mut h, lbl);
            } else {
                hash_bool(&mut h, false);
            }
            hash_str_bytes(&mut h, &msg.markdown);
        }
    }
    h
}

pub(crate) fn item_render_fingerprint(item: &ChatBlockItem) -> u64 {
    let mut h = FNV_OFFSET_BASIS;
    hash_u64(&mut h, item.id);
    hash_u64(&mut h, i64::from(item.turn_id) as u64);
    hash_u64(&mut h, i64::from(item.group_id) as u64);
    hash_u64(&mut h, u64::from(item.content_revision));
    let flags = u64::from(item.author == AuthorRole::Agent)
        | (u64::from(item.is_first_in_turn) << 1)
        | (u64::from(item.is_last_in_turn) << 2)
        | (u64::from(item.expanded) << 3);
    hash_u64(&mut h, flags);

    match &item.payload {
        BlockPayload::Text {
            kind,
            markdown,
            raw_override,
        } => {
            hash_u64(&mut h, 1);
            hash_u64(&mut h, *kind as u64);
            hash_str_identity(&mut h, markdown);
            if let Some(raw) = raw_override {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, raw);
            } else {
                hash_bool(&mut h, false);
            }
        }
        BlockPayload::Code(cb) => {
            hash_u64(&mut h, 2);
            hash_bool(&mut h, cb.fence_closed);
            hash_str_identity(&mut h, &cb.lang);
            hash_str_identity(&mut h, &cb.code);
        }
        BlockPayload::ToolGroup {
            title,
            elapsed_secs,
        } => {
            hash_u64(&mut h, 3);
            hash_str_identity(&mut h, title);
            hash_u64(&mut h, u64::from(elapsed_secs.unwrap_or(0)));
        }
        BlockPayload::ToolCall(tc) => {
            hash_u64(&mut h, 4);
            hash_str_identity(&mut h, &tc.tool_id);
            hash_u64(&mut h, tc.badge as u64);
            hash_u64(&mut h, tc.status as u64);
            hash_str_identity(&mut h, &tc.title);
            hash_u64(&mut h, tc.content_revision);
            hash_str_identity(&mut h, &tc.detail);
            hash_usize(&mut h, tc.diffs.as_ptr() as usize);
            hash_usize(&mut h, tc.diffs.len());
            hash_bool(&mut h, tc.body_blob.is_some());
            hash_bool(&mut h, tc.has_loaded_body());
        }
        BlockPayload::Thought(th) => {
            hash_u64(&mut h, 5);
            hash_str_identity(&mut h, &th.title);
            hash_str_identity(&mut h, &th.detail);
        }
        BlockPayload::Plan(pl) => {
            hash_u64(&mut h, 6);
            hash_u64(&mut h, pl.status as u64);
            hash_usize(&mut h, pl.lines.as_ptr() as usize);
            hash_usize(&mut h, pl.lines.len());
        }
        BlockPayload::Image(img) => {
            hash_u64(&mut h, 7);
            if let Some((w, ht)) = img.size {
                hash_bool(&mut h, true);
                hash_u64(&mut h, u64::from(w));
                hash_u64(&mut h, u64::from(ht));
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(uri) = img.source_uri.as_deref() {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, uri);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(alt) = img.alt.as_deref() {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, alt);
            } else {
                hash_bool(&mut h, false);
            }
            hash_u64(&mut h, u64::from(img.zoom.map_or(u32::MAX, f32::to_bits)));
            hash_usize(
                &mut h,
                img.image
                    .as_ref()
                    .map_or(0, |arc| std::sync::Arc::as_ptr(arc) as usize),
            );
        }
        BlockPayload::Files(files) => {
            hash_u64(&mut h, 13);
            hash_usize(&mut h, files.files.len());
            for f in &files.files {
                hash_str_identity(&mut h, &f.path);
                hash_str_identity(&mut h, &f.name);
                hash_bool(&mut h, f.is_dir);
            }
        }
        BlockPayload::EditedFiles(ef) => {
            hash_u64(&mut h, 8);
            hash_usize(&mut h, ef.files.as_ptr() as usize);
            hash_usize(&mut h, ef.files.len());
            hash_bool(&mut h, ef.is_reverted);
            hash_bool(&mut h, ef.checkpoint_reverted);
            hash_bool(&mut h, ef.can_undo_or_redo());
        }
        BlockPayload::ThematicBreak => {
            hash_u64(&mut h, 9);
        }
        BlockPayload::Loading => {
            hash_u64(&mut h, 10);
        }
        BlockPayload::SubagentCard(card) => {
            hash_u64(&mut h, 11);
            hash_str_identity(&mut h, &card.session_id);
            hash_str_identity(&mut h, &card.title);
            if let Some(desc) = &card.description {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, desc);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(model) = &card.model_label {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, model);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(cwd) = &card.cwd {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, cwd);
            } else {
                hash_bool(&mut h, false);
            }
            hash_str_identity(&mut h, card.state.short_label());
            hash_bool(&mut h, card.can_cancel);
            hash_bool(&mut h, card.has_pending_approval);
            hash_usize(&mut h, card.tool_count);
            if let Some(act) = &card.latest_activity {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, act);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(err) = card.state.error_message() {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, err);
            } else {
                hash_bool(&mut h, false);
            }
        }
        BlockPayload::SessionMessage(msg) => {
            hash_u64(&mut h, 12);
            hash_str_identity(&mut h, &msg.message_id);
            hash_bool(&mut h, msg.is_outgoing);
            if let Some(sid) = &msg.sender_session_id {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, sid);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(sid) = &msg.recipient_session_id {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, sid);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(lbl) = &msg.sender_label {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, lbl);
            } else {
                hash_bool(&mut h, false);
            }
            if let Some(lbl) = &msg.recipient_label {
                hash_bool(&mut h, true);
                hash_str_identity(&mut h, lbl);
            } else {
                hash_bool(&mut h, false);
            }
            hash_str_identity(&mut h, &msg.markdown);
        }
    }

    h
}

pub(crate) fn search_matches_fingerprint(
    search_results: Option<&ChatSearchResults>,
    idx: usize,
) -> u64 {
    let Some(res) = search_results else {
        return 0;
    };
    let start = res.matches.partition_point(|m| m.item_idx < idx);
    let mut h = FNV_OFFSET_BASIS;
    let mut count = 0usize;
    for (offset, m) in res.matches[start..].iter().enumerate() {
        if m.item_idx != idx {
            break;
        }
        count += 1;
        hash_usize(&mut h, m.start_col);
        hash_usize(&mut h, m.end_col);
        hash_bool(&mut h, res.current == Some(start + offset));
    }
    if count == 0 { 0 } else { h }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RowSelectionKey {
    is_start: bool,
    is_end: bool,
    start_offset: usize,
    end_offset: usize,
}

fn row_selection_key(
    resolved_sel: Option<ResolvedSelection>,
    idx: usize,
) -> Option<RowSelectionKey> {
    let sel = resolved_sel?;
    if (sel.start_ix == sel.end_ix && sel.start_offset == sel.end_offset)
        || idx < sel.start_ix
        || idx > sel.end_ix
    {
        return None;
    }
    Some(RowSelectionKey {
        is_start: idx == sel.start_ix,
        is_end: idx == sel.end_ix,
        start_offset: if idx == sel.start_ix {
            sel.start_offset
        } else {
            0
        },
        end_offset: if idx == sel.end_ix {
            sel.end_offset
        } else {
            usize::MAX
        },
    })
}

const ROW_FLAG_PREV_THEMATIC_BREAK: u16 = 1 << 0;
const ROW_FLAG_ALLOW_INLINE_AVATAR: u16 = 1 << 1;
const ROW_FLAG_HIDE_INLINE_AVATAR: u16 = 1 << 2;
const ROW_FLAG_NEXT_SAME_TURN: u16 = 1 << 3;
const ROW_FLAG_NEXT_IS_TOOL: u16 = 1 << 4;
const ROW_FLAG_FOLLOWED_BY_PERMISSION: u16 = 1 << 5;
const ROW_FLAG_HAS_TURN_DIFF_BACKEND: u16 = 1 << 6;
const ROW_FLAG_HAS_USER_CHECKPOINT: u16 = 1 << 7;
const ROW_FLAG_IS_LIVE_STREAMING: u16 = 1 << 8;
const ROW_FLAG_IS_REVERTING: u16 = 1 << 9;
const ROW_FLAG_ALLOW_INCOMPLETE_LINKS: u16 = 1 << 10;
const ROW_FLAG_HOVERED_REVIEW: u16 = 1 << 11;
const ROW_FLAG_SUPPRESS_HOVER: u16 = 1 << 12;
const ROW_FLAG_HOVERED_TOOL_ROW: u16 = 1 << 13;

const ROW_LAYOUT_FLAGS_MASK: u16 = ROW_FLAG_PREV_THEMATIC_BREAK
    | ROW_FLAG_NEXT_SAME_TURN
    | ROW_FLAG_NEXT_IS_TOOL
    | ROW_FLAG_FOLLOWED_BY_PERMISSION
    | ROW_FLAG_HAS_TURN_DIFF_BACKEND
    | ROW_FLAG_HAS_USER_CHECKPOINT
    | ROW_FLAG_IS_REVERTING
    | ROW_FLAG_ALLOW_INCOMPLETE_LINKS;

const NO_INTERACTIVE_CARET: u32 = u32::MAX;

#[inline]
fn row_interactive_caret_offset(active_caret: Option<ActiveCaret>, idx: usize) -> u32 {
    active_caret
        .filter(|caret| caret.item_idx == idx)
        .map_or(NO_INTERACTIVE_CARET, |caret| {
            caret.offset.min((NO_INTERACTIVE_CARET - 1) as usize) as u32
        })
}

/// Captures every non-geometric dependency of a row's rendered subtree.
/// Width, height, and origin are checked by GPUI's `ViewElementCacheKey::bounds`.
/// Fields are ordered by descending alignment and boolean flags are bit-packed
/// to minimize padding and speed up per-frame equality checks in `RowSlotMap`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CachedRowContentKey {
    idx: usize,
    style_epoch: u64,
    avatar_ptr: usize,
    item_fp: u64,
    search_fp: u64,
    selection: Option<RowSelectionKey>,
    avatar_size_bits: u32,
    interactive_caret_offset: u32,
    flags: u16,
    edited_files_width_bucket: u16,
}

const _: () = assert!(std::mem::size_of::<CachedRowContentKey>() <= 80);

impl CachedRowContentKey {
    fn affects_layout(&self, other: &Self) -> bool {
        self.idx != other.idx
            || self.style_epoch != other.style_epoch
            || self.avatar_size_bits != other.avatar_size_bits
            || self.item_fp != other.item_fp
            || ((self.flags ^ other.flags) & ROW_LAYOUT_FLAGS_MASK) != 0
            || self.edited_files_width_bucket != other.edited_files_width_bucket
    }
}

#[derive(Clone)]
struct CachedRowSnapshot {
    idx: usize,
    item_id: u64,
    sticky: StickyAvatarState,
    resolved_sel: Option<ResolvedSelection>,
    active_caret: Option<ActiveCaret>,
    allow_inline_avatar: bool,
    local_texts: Rc<RefCell<Vec<RenderedTextBlock>>>,
    #[cfg(test)]
    render_count: Rc<Cell<usize>>,
}

struct CachedRowSlot {
    entity: Entity<CachedChatRowView>,
    key: CachedRowContentKey,
    local_texts: Rc<RefCell<Vec<RenderedTextBlock>>>,
    last_used: Cell<u64>,
    prune_gen: u64,
    #[cfg(test)]
    render_count: Rc<Cell<usize>>,
}

#[derive(Default)]
pub(crate) struct ChatRowCache {
    slots: RefCell<RowSlotMap>,
    style_epoch: Cell<u64>,
    clock: Cell<u64>,
    prune_gen: Cell<u64>,
}

impl std::fmt::Debug for ChatRowCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatRowCache")
            .field("cached_rows", &self.slots.borrow().len())
            .field("style_epoch", &self.style_epoch.get())
            .field("clock", &self.clock.get())
            .field("prune_gen", &self.prune_gen.get())
            .finish()
    }
}

impl ChatRowCache {
    pub(crate) fn clear(&self) {
        self.slots.borrow_mut().clear();
        self.clock.set(0);
        self.prune_gen.set(0);
    }

    pub(crate) fn remove(&self, item_id: u64) {
        self.slots.borrow_mut().remove(&item_id);
    }

    pub(crate) fn bump_style_epoch(&self) {
        self.style_epoch.set(self.style_epoch.get().wrapping_add(1));
    }

    #[inline]
    fn tick(&self) -> u64 {
        let next = self.clock.get().wrapping_add(1);
        self.clock.set(next);
        next
    }

    fn insert_bounded(&self, item_id: u64, slot: CachedRowSlot) {
        let mut slots = self.slots.borrow_mut();
        if !slots.contains_key(&item_id) && slots.len() >= MAX_CACHED_ROW_SLOTS {
            let drop_count = slots.len().saturating_sub(MAX_CACHED_ROW_SLOTS * 3 / 4);
            if drop_count > 0 {
                let mut ages: Vec<(u64, u64)> = slots
                    .iter()
                    .map(|(&id, entry)| (entry.last_used.get(), id))
                    .collect();
                if drop_count < ages.len() {
                    ages.select_nth_unstable_by_key(drop_count - 1, |&(age, _)| age);
                }
                for &(_, id) in &ages[..drop_count.min(ages.len())] {
                    slots.remove(&id);
                }
            }
        }
        slots.insert(item_id, slot);
    }

    #[cfg(test)]
    pub(crate) fn slot_entity_id(&self, item_id: u64) -> Option<gpui::EntityId> {
        self.slots
            .borrow()
            .get(&item_id)
            .map(|slot| slot.entity.entity_id())
    }

    #[cfg(test)]
    pub(crate) fn slot_render_count(&self, item_id: u64) -> Option<usize> {
        self.slots
            .borrow()
            .get(&item_id)
            .map(|slot| slot.render_count.get())
    }

    #[cfg(test)]
    pub(crate) fn cached_slot_count(&self) -> usize {
        self.slots.borrow().len()
    }

    pub(crate) fn prune_missing(&self, items: &[ChatBlockItem]) {
        let mut slots = self.slots.borrow_mut();
        if slots.is_empty() {
            return;
        }
        if items.is_empty() {
            slots.clear();
            return;
        }
        let mut prune_gen = self.prune_gen.get().wrapping_add(1);
        if prune_gen == 0 {
            prune_gen = 1;
        }
        self.prune_gen.set(prune_gen);
        let target = slots.len();
        let mut found = 0usize;
        for b in items {
            if let Some(slot) = slots.get_mut(&b.id)
                && slot.prune_gen != prune_gen
            {
                slot.prune_gen = prune_gen;
                found += 1;
                if found == target {
                    return;
                }
            }
        }
        slots.retain(|_, slot| slot.prune_gen == prune_gen);
    }
}

pub(crate) struct CachedChatRowView {
    chat_view: WeakEntity<ChatView>,
    snapshot: CachedRowSnapshot,
}

impl Render for CachedChatRowView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.snapshot.local_texts.borrow_mut().clear();
        #[cfg(test)]
        self.snapshot
            .render_count
            .set(self.snapshot.render_count.get() + 1);
        let Some(chat_view) = self.chat_view.upgrade() else {
            return div().into_any_element();
        };
        let snap = &self.snapshot;
        let inner = chat_view.update(cx, |this, chat_cx| {
            let resolved_idx = this
                .model
                .items
                .get(snap.idx)
                .is_some_and(|b| b.id == snap.item_id)
                .then_some(snap.idx)
                .or_else(|| this.model.items.iter().position(|b| b.id == snap.item_id));
            let Some(idx) = resolved_idx else {
                return div().into_any_element();
            };
            let Some(item) = this.model.items.get(idx) else {
                return div().into_any_element();
            };
            this.render_row_body(
                idx,
                item,
                &snap.sticky,
                snap.resolved_sel,
                snap.active_caret,
                snap.allow_inline_avatar,
                &snap.local_texts,
                chat_cx,
            )
        });
        ClearLocalTextsOnPrepaint {
            local_texts: Rc::clone(&snap.local_texts),
            inner,
        }
        .into_any_element()
    }
}

struct ClearLocalTextsOnPrepaint {
    local_texts: Rc<RefCell<Vec<RenderedTextBlock>>>,
    inner: AnyElement,
}

impl Element for ClearLocalTextsOnPrepaint {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.local_texts.borrow_mut().clear();
        self.inner.prepaint(window, cx);
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(window, cx);
    }
}

struct CachedRowTextReplay {
    local_texts: Rc<RefCell<Vec<RenderedTextBlock>>>,
    target_texts: Rc<RefCell<Vec<RenderedTextBlock>>>,
    inner: AnyElement,
}

impl Element for CachedRowTextReplay {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        (self.inner.request_layout(window, cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.prepaint(window, cx);
        let cached = self.local_texts.borrow();
        if !cached.is_empty() {
            self.target_texts
                .borrow_mut()
                .extend(cached.iter().cloned());
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        (): &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        self.inner.paint(window, cx);
    }
}

impl ChatView {
    fn is_row_cacheable(&self, item: &ChatBlockItem, cx: &App) -> bool {
        let kind = item.kind();
        if kind == BlockKind::Loading {
            return false;
        }
        if item
            .as_subagent_card()
            .is_some_and(|card| card.state.is_active() || card.has_pending_approval)
        {
            return false;
        }
        if kind == BlockKind::ToolGroup && self.model.is_tool_group_active(item.group_id) {
            return false;
        }
        if item.as_tool_call().is_some_and(|tc| {
            tc.status == ToolStatus::InProgress || (item.expanded && tc.is_body_offloaded())
        }) || (item.expanded && self.tool_blobs.in_flight.contains_key(&item.id))
        {
            return false;
        }
        if item_uses_mermaid(item) {
            return false;
        }
        if kind == BlockKind::Image
            && (self.inline_image_zoom_pill_visible(item.id)
                || item
                    .as_image()
                    .is_some_and(|img| img.image.is_none() && img.source_uri.is_some()))
        {
            return false;
        }
        !self.has_active_inline_quote_for_item(item.id, cx)
    }

    fn wrap_row_with_live_aura(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        aura_state: AuraState,
        inner: AnyElement,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_top_pad = if idx == 0 { 14.0 } else { 0.0 };
        let aura_id = SharedString::from(format!("chat-inline-aura-{}", item.turn_id));
        let row_body = div()
            .relative()
            .w_full()
            .min_w_0()
            .child(inner)
            .child(div().absolute().left(px(18.)).top(px(row_top_pad)).child(
                self.render_avatar_with_aura_for_turn(
                    item.author,
                    Some(item.turn_id),
                    aura_state,
                    aura_id,
                    cx,
                ),
            ))
            .into_any_element();
        crate::chat_view::TrackRowBounds::new(
            item.id,
            idx,
            self.selection_state.rendered_row_bounds.clone(),
            row_body,
        )
        .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_uncached_row(
        &self,
        idx: usize,
        item: &ChatBlockItem,
        sticky: &StickyAvatarState,
        resolved_sel: Option<ResolvedSelection>,
        active_caret: Option<ActiveCaret>,
        has_live_inline_aura: bool,
        aura_state: AuraState,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if has_live_inline_aura {
            let body = self.render_row_body(
                idx,
                item,
                sticky,
                resolved_sel,
                active_caret,
                false,
                &self.selection_state.rendered_texts,
                cx,
            );
            self.wrap_row_with_live_aura(idx, item, aura_state, body, cx)
        } else {
            self.render_row(idx, item, sticky, resolved_sel, active_caret, cx)
        }
    }

    pub(crate) fn render_list_row_with_metrics(
        &self,
        metrics: ChatListItemMetrics,
        sticky: &StickyAvatarState,
        resolved_sel: Option<ResolvedSelection>,
        active_caret: Option<ActiveCaret>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if metrics.index == self.model.items.len() {
            return self.render_composer_row(window, cx);
        }
        let Some(item) = self.model.items.get(metrics.index) else {
            return div().into_any_element();
        };

        let idx = metrics.index;
        let hide_inline_avatar = sticky.is_sticking && sticky.active_turn_id == Some(item.turn_id);
        let show_inline_avatar = item.is_first_in_turn && !hide_inline_avatar;
        let active_turn = self.model.active_streaming_turn_id();
        let aura_state = if item.author == AuthorRole::Agent && active_turn == Some(item.turn_id) {
            AuraState::Active
        } else if item.author == AuthorRole::Agent
            && self.overlays.fading_aura_turn == Some(item.turn_id)
        {
            AuraState::Fading
        } else {
            AuraState::Hidden
        };
        let has_live_inline_aura = show_inline_avatar && aura_state != AuraState::Hidden;
        let allow_inline_avatar = !has_live_inline_aura;

        if !self.is_row_cacheable(item, cx) {
            self.render_cache.row_cache.remove(item.id);
            return self.render_uncached_row(
                idx,
                item,
                sticky,
                resolved_sel,
                active_caret,
                has_live_inline_aura,
                aura_state,
                cx,
            );
        }
        let Some(measured_h) = metrics.measured_height else {
            self.render_cache.row_cache.remove(item.id);
            return self.render_uncached_row(
                idx,
                item,
                sticky,
                resolved_sel,
                active_caret,
                has_live_inline_aura,
                aura_state,
                cx,
            );
        };

        let next_item = self.model.items.get(idx + 1);
        let next_is_same_turn = next_item.is_some_and(|next| next.turn_id == item.turn_id);
        let next_is_tool = next_is_same_turn
            && next_item.is_some_and(|next| {
                matches!(next.kind(), BlockKind::ToolCall | BlockKind::ToolGroup)
            });
        let followed_by_permission = next_item.is_none()
            && (self.queue.pending_permission.is_some()
                || self.queue.pending_elicitation.is_some()
                || self.has_any_subagent_needs_approval())
            && item.author == AuthorRole::Agent;
        let has_turn_diff_backend = self.turn_diff.backend.is_some();
        let has_user_checkpoint = item.author == AuthorRole::User
            && has_turn_diff_backend
            && self.model.checkpoint_for_turn(item.turn_id).is_some();
        let prev_is_thematic_break = idx > 0
            && self.model.items.get(idx - 1).is_some_and(|prev| {
                prev.turn_id == item.turn_id && prev.kind() == BlockKind::ThematicBreak
            });
        let avatar_ptr = match item.author {
            AuthorRole::User => self
                .avatars
                .user_avatar
                .as_ref()
                .map_or(0usize, |img| std::sync::Arc::as_ptr(img) as usize),
            AuthorRole::Agent => self
                .avatars
                .agent_avatar
                .as_ref()
                .map_or(0usize, |img| std::sync::Arc::as_ptr(img) as usize),
        };
        let search_results = self
            .search
            .open
            .then_some(self.search.results.as_ref())
            .flatten();
        let search_fp = search_matches_fingerprint(search_results, idx);
        let edited_files_width_bucket = if item.kind() == BlockKind::EditedFiles {
            let vp_w: f32 = self.list_state.viewport_bounds().size.width.into();
            if vp_w.is_finite() && vp_w > 0.0 {
                (vp_w / 8.0).round().clamp(1.0, f32::from(u16::MAX)) as u16
            } else {
                0
            }
        } else {
            0
        };
        let mut flags = 0u16;
        if prev_is_thematic_break {
            flags |= ROW_FLAG_PREV_THEMATIC_BREAK;
        }
        if allow_inline_avatar {
            flags |= ROW_FLAG_ALLOW_INLINE_AVATAR;
        }
        if hide_inline_avatar {
            flags |= ROW_FLAG_HIDE_INLINE_AVATAR;
        }
        if next_is_same_turn {
            flags |= ROW_FLAG_NEXT_SAME_TURN;
        }
        if next_is_tool {
            flags |= ROW_FLAG_NEXT_IS_TOOL;
        }
        if followed_by_permission {
            flags |= ROW_FLAG_FOLLOWED_BY_PERMISSION;
        }
        if has_turn_diff_backend {
            flags |= ROW_FLAG_HAS_TURN_DIFF_BACKEND;
        }
        if has_user_checkpoint {
            flags |= ROW_FLAG_HAS_USER_CHECKPOINT;
        }
        if active_turn == Some(item.turn_id) {
            flags |= ROW_FLAG_IS_LIVE_STREAMING;
        }
        if self.turn_diff.reverting_item_ids.contains(&item.id) {
            flags |= ROW_FLAG_IS_REVERTING;
        }
        if self.model.is_streaming && idx + 1 == self.model.items.len() {
            flags |= ROW_FLAG_ALLOW_INCOMPLETE_LINKS;
        }
        let suppress_hover = self.list_state.is_hover_suppressed_on_scroll();
        if !suppress_hover && self.render_cache.hovered_tool_row.get() == Some(item.id) {
            flags |= ROW_FLAG_HOVERED_TOOL_ROW;
        }
        if !suppress_hover && self.render_cache.hovered_review_item.get() == Some(item.id) {
            flags |= ROW_FLAG_HOVERED_REVIEW;
        }
        if suppress_hover
            && matches!(
                item.kind(),
                BlockKind::EditedFiles
                    | BlockKind::SubagentCard
                    | BlockKind::SessionMessage
                    | BlockKind::Code
            )
        {
            flags |= ROW_FLAG_SUPPRESS_HOVER;
        }
        let new_key = CachedRowContentKey {
            idx,
            style_epoch: self.render_cache.row_cache.style_epoch.get(),
            avatar_ptr,
            item_fp: item_render_fingerprint(item),
            search_fp,
            selection: row_selection_key(resolved_sel, idx),
            avatar_size_bits: self.effective_avatar_size().to_bits(),
            interactive_caret_offset: row_interactive_caret_offset(active_caret, idx),
            flags,
            edited_files_width_bucket,
        };

        let item_id = item.id;
        if metrics.is_scrolling {
            let drop_stale = self
                .render_cache
                .row_cache
                .slots
                .borrow()
                .get(&item_id)
                .is_some_and(|slot| slot.key != new_key);
            if drop_stale {
                self.render_cache.row_cache.remove(item_id);
            }
            return self.render_uncached_row(
                idx,
                item,
                sticky,
                resolved_sel,
                active_caret,
                has_live_inline_aura,
                aura_state,
                cx,
            );
        }
        let (cached_hit, layout_changed) = {
            let slots = self.render_cache.row_cache.slots.borrow();
            match slots.get(&item_id) {
                Some(slot) if slot.key == new_key => {
                    slot.last_used.set(self.render_cache.row_cache.tick());
                    (
                        Some((slot.entity.clone(), Rc::clone(&slot.local_texts))),
                        false,
                    )
                }
                Some(slot) if slot.key.affects_layout(&new_key) => (None, true),
                _ => (None, false),
            }
        };
        if layout_changed {
            self.render_cache.row_cache.remove(item_id);
            return self.render_uncached_row(
                idx,
                item,
                sticky,
                resolved_sel,
                active_caret,
                has_live_inline_aura,
                aura_state,
                cx,
            );
        }

        let (entity, local_texts) = if let Some(hit) = cached_hit {
            hit
        } else {
            let local_texts = Rc::new(RefCell::new(Vec::new()));
            #[cfg(test)]
            let render_count = Rc::new(Cell::new(0));
            let snapshot = CachedRowSnapshot {
                idx,
                item_id,
                sticky: sticky.clone(),
                resolved_sel,
                active_caret,
                allow_inline_avatar,
                local_texts: Rc::clone(&local_texts),
                #[cfg(test)]
                render_count: Rc::clone(&render_count),
            };
            let chat_weak = cx.weak_entity();
            let entity = cx.new(|_| CachedChatRowView {
                chat_view: chat_weak,
                snapshot,
            });
            let tick = self.render_cache.row_cache.tick();
            self.render_cache.row_cache.insert_bounded(
                item_id,
                CachedRowSlot {
                    entity: entity.clone(),
                    key: new_key,
                    local_texts: Rc::clone(&local_texts),
                    last_used: Cell::new(tick),
                    prune_gen: 0,
                    #[cfg(test)]
                    render_count,
                },
            );
            (entity, local_texts)
        };

        let inner_view = entity
            .cached(StyleRefinement::default().w(metrics.width).h(measured_h))
            .into_any_element();

        let replayed = CachedRowTextReplay {
            local_texts,
            target_texts: Rc::clone(&self.selection_state.rendered_texts),
            inner: inner_view,
        }
        .into_any_element();

        if has_live_inline_aura {
            self.wrap_row_with_live_aura(idx, item, aura_state, replayed, cx)
        } else {
            crate::chat_view::TrackRowBounds::new(
                item.id,
                idx,
                self.selection_state.rendered_row_bounds.clone(),
                replayed,
            )
            .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CodeBlock, TextKind, ThoughtBlock, ToolBadge, ToolCallBlock};

    #[test]
    fn item_fingerprint_detects_block_mutations() {
        let mut item =
            ChatBlockItem::text(1, 1, AuthorRole::Agent, TextKind::Paragraph, "hello", None);
        let fp1 = item_render_fingerprint(&item);
        item.expanded = true;
        let fp2 = item_render_fingerprint(&item);
        assert_ne!(fp1, fp2);

        item.payload = BlockPayload::Code(Box::new(CodeBlock {
            code: "let x = 1;".to_string(),
            lang: "rust".into(),
            fence_closed: true,
        }));
        let fp3 = item_render_fingerprint(&item);
        assert_ne!(fp2, fp3);

        item.payload = BlockPayload::ToolCall(Box::new(ToolCallBlock {
            tool_id: "t1".into(),
            badge: ToolBadge::Read,
            status: ToolStatus::Completed,
            title: "Read Cargo.toml".into(),
            detail: "ok".to_string(),
            diffs: Vec::new(),
            body_blob: None,
            content_revision: 1,
        }));
        let fp4 = item_render_fingerprint(&item);
        if let BlockPayload::ToolCall(tc) = &mut item.payload {
            tc.bump_revision();
        }
        let fp5 = item_render_fingerprint(&item);
        assert_ne!(fp4, fp5);

        item.payload = BlockPayload::Thought(Box::new(ThoughtBlock {
            title: "Thinking".into(),
            detail: "step".into(),
        }));
        let fp6 = item_render_fingerprint(&item);
        assert_ne!(fp5, fp6);

        let mut code_item = ChatBlockItem::code(2, 1, AuthorRole::Agent, "rust", "fn a() {}");
        let cfp1 = item_render_fingerprint(&code_item);
        if let Some(cb) = code_item.as_code_mut() {
            cb.code.push_str("\nfn b() {}");
        }
        let cfp2 = item_render_fingerprint(&code_item);
        assert_ne!(cfp1, cfp2);

        let mut group_item = ChatBlockItem::tool_group(3, 1, 1, "Worked (2 shells)");
        let gfp1 = item_render_fingerprint(&group_item);
        assert!(group_item.set_tool_group_elapsed_secs(Some(15)));
        let gfp2 = item_render_fingerprint(&group_item);
        assert_ne!(gfp1, gfp2);
    }
}
