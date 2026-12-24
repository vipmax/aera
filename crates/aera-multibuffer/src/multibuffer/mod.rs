pub mod buffer;
pub mod coordinate;
pub mod disk_state;
pub mod edit;
pub mod excerpt;
mod sparse_hunk;

pub use buffer::{
    BaselineLines, Buffer, BufferId, BufferLineIter, BufferPoint, BufferStorage, ChunkedLineIter,
    ChunkedLines, FlatLineIter, FlatLines, LineChunk, split_lines_preserving_trailing_newline,
};
pub use coordinate::{ExcerptLocation, MultiBufferPoint, MultiBufferRow};
pub use disk_state::FileDiskState;
pub use edit::{EditTransaction, MultiBufferUndoManager, TextEdit};
pub use excerpt::{
    DiffHunk, DiffHunkLines, DiffLine, DiffLineKind, DiffLineMeta, DiffLineView, Excerpt,
    ExcerptId, FileDiffStatus,
};

use crate::text_diff::compute_hunk_from_line_iters;
use crate::word_diff::process_word_diffs_flat;
use std::collections::{HashMap, HashSet};
use std::iter::FusedIterator;
use std::ops::{Index, IndexMut};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SELF_SAVE_GRACE_WINDOW: Duration = Duration::from_secs(2);
const BUFFER_SHARDS: usize = 128;
const EXCERPT_CHUNK_TARGET: usize = 64;
const EXCERPT_CHUNK_SPLIT_LIMIT: usize = 128;

/// Sharded copy-on-write map from [`BufferId`] to `Arc<Buffer>`.
///
/// Cloning [`BufferMap`] bumps at most `BUFFER_SHARDS` (128) `Arc` refcounts regardless of total
/// buffer count, and single-buffer edits only trigger `CoW` on one small sorted shard.
type BufferShard = Arc<Vec<(BufferId, Arc<Buffer>)>>;

#[derive(Clone)]
pub struct BufferMap {
    shards: [Option<BufferShard>; BUFFER_SHARDS],
    len: usize,
}

impl std::fmt::Debug for BufferMap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BufferMap")
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}

impl Default for BufferMap {
    fn default() -> Self {
        Self::new()
    }
}

impl BufferMap {
    pub const fn new() -> Self {
        Self {
            shards: [const { None }; BUFFER_SHARDS],
            len: 0,
        }
    }

    #[inline]
    fn shard_index(id: BufferId) -> usize {
        ((id.0.wrapping_mul(0x9E37_79B9_7F4A_7C15)) >> 57) as usize
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn get(&self, id: &BufferId) -> Option<&Arc<Buffer>> {
        let shard = self.shards[Self::shard_index(*id)].as_deref()?;
        let pos = shard.binary_search_by_key(id, |(bid, _)| *bid).ok()?;
        Some(&shard[pos].1)
    }

    pub fn get_mut(&mut self, id: &BufferId) -> Option<&mut Arc<Buffer>> {
        let idx = Self::shard_index(*id);
        let shard_opt = &mut self.shards[idx];
        let shard_read = shard_opt.as_deref()?;
        let pos = shard_read.binary_search_by_key(id, |(bid, _)| *bid).ok()?;
        let shard_vec = Arc::make_mut(shard_opt.as_mut()?);
        Some(&mut shard_vec[pos].1)
    }

    pub fn insert(&mut self, id: BufferId, buffer: Arc<Buffer>) -> Option<Arc<Buffer>> {
        let idx = Self::shard_index(id);
        let shard_arc = self.shards[idx].get_or_insert_with(|| Arc::new(Vec::with_capacity(4)));
        let shard_vec = Arc::make_mut(shard_arc);
        match shard_vec.binary_search_by_key(&id, |(bid, _)| *bid) {
            Ok(pos) => Some(std::mem::replace(&mut shard_vec[pos].1, buffer)),
            Err(pos) => {
                shard_vec.insert(pos, (id, buffer));
                self.len += 1;
                None
            }
        }
    }

    pub fn remove(&mut self, id: &BufferId) -> Option<Arc<Buffer>> {
        let idx = Self::shard_index(*id);
        let pos = {
            let shard = self.shards[idx].as_deref()?;
            shard.binary_search_by_key(id, |(bid, _)| *bid).ok()?
        };
        let shard_arc = self.shards[idx].as_mut()?;
        let shard_vec = Arc::make_mut(shard_arc);
        let (_, removed) = shard_vec.remove(pos);
        self.len = self.len.saturating_sub(1);
        if shard_vec.is_empty() {
            self.shards[idx] = None;
        }
        Some(removed)
    }

    pub fn clear(&mut self) {
        self.shards = [const { None }; BUFFER_SHARDS];
        self.len = 0;
    }

    pub fn take_all(&mut self) -> Vec<(BufferId, Arc<Buffer>)> {
        let mut out = Vec::with_capacity(self.len);
        for slot in &mut self.shards {
            if let Some(arc_vec) = slot.take() {
                out.extend(Arc::unwrap_or_clone(arc_vec));
            }
        }
        self.len = 0;
        out
    }

    pub fn values(&self) -> impl Iterator<Item = &Arc<Buffer>> {
        self.shards
            .iter()
            .flatten()
            .flat_map(|arc_vec| arc_vec.iter().map(|(_, buf)| buf))
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut Arc<Buffer>> {
        self.shards
            .iter_mut()
            .flatten()
            .flat_map(|arc_vec| Arc::make_mut(arc_vec).iter_mut().map(|(_, buf)| buf))
    }

    pub fn clear_all_dirty_flags(&mut self) {
        for slot in self.shards.iter_mut().flatten() {
            if slot.iter().any(|(_, b)| b.is_dirty) {
                for (_, buf_arc) in Arc::make_mut(slot) {
                    if buf_arc.is_dirty {
                        Arc::make_mut(buf_arc).is_dirty = false;
                    }
                }
            }
        }
    }
}

/// Chunked copy-on-write list of [`Excerpt`]s with `O(log(E/64))` indexing and localized mutation.
#[derive(Debug, Clone, Default)]
pub struct ExcerptList {
    chunks: Vec<Arc<Vec<Excerpt>>>,
    chunk_ends: Vec<usize>,
    len: usize,
}

impl ExcerptList {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn from_vec(mut items: Vec<Excerpt>) -> Self {
        let len = items.len();
        if len == 0 {
            return Self::default();
        }
        if len <= EXCERPT_CHUNK_TARGET {
            if items.capacity() > EXCERPT_CHUNK_TARGET * 2 {
                items.shrink_to_fit();
            }
            return Self {
                chunks: vec![Arc::new(items)],
                chunk_ends: vec![len],
                len,
            };
        }
        let chunk_count = len.div_ceil(EXCERPT_CHUNK_TARGET);
        let mut chunks = Vec::with_capacity(chunk_count);
        let mut chunk_ends = Vec::with_capacity(chunk_count);
        let mut running = 0usize;
        let mut it = items.into_iter();
        while let Some(chunk) = buffer::take_chunk(&mut it, EXCERPT_CHUNK_TARGET) {
            running += chunk.len();
            chunks.push(Arc::new(chunk));
            chunk_ends.push(running);
        }
        Self {
            chunks,
            chunk_ends,
            len,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    #[inline]
    fn locate(&self, index: usize) -> Option<(usize, usize)> {
        if index >= self.len {
            return None;
        }
        let chunk_idx = self.chunk_ends.partition_point(|&end| end <= index);
        let chunk_start = if chunk_idx == 0 {
            0
        } else {
            self.chunk_ends[chunk_idx - 1]
        };
        Some((chunk_idx, index - chunk_start))
    }

    #[inline]
    pub fn get(&self, index: usize) -> Option<&Excerpt> {
        let (ci, local) = self.locate(index)?;
        self.chunks.get(ci)?.get(local)
    }

    pub fn get_mut(&mut self, index: usize) -> Option<&mut Excerpt> {
        let (ci, local) = self.locate(index)?;
        let vec = Arc::make_mut(self.chunks.get_mut(ci)?);
        vec.get_mut(local)
    }

    #[inline]
    pub fn iter(&self) -> ExcerptIter<'_> {
        ExcerptIter {
            chunks: &self.chunks,
            chunk_idx: 0,
            local_idx: 0,
            remaining: self.len,
        }
    }

    pub fn push(&mut self, excerpt: Excerpt) {
        if let Some(last_arc) = self.chunks.last_mut()
            && last_arc.len() < EXCERPT_CHUNK_TARGET
        {
            Arc::make_mut(last_arc).push(excerpt);
            if let Some(last_end) = self.chunk_ends.last_mut() {
                *last_end += 1;
            }
            self.len += 1;
            return;
        }
        let mut new_vec = Vec::with_capacity(EXCERPT_CHUNK_TARGET.min(8));
        new_vec.push(excerpt);
        self.chunks.push(Arc::new(new_vec));
        self.len += 1;
        self.chunk_ends.push(self.len);
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
        self.chunk_ends.clear();
        self.len = 0;
    }

    pub fn take_vec(&mut self) -> Vec<Excerpt> {
        let mut out = Vec::with_capacity(self.len);
        for chunk in self.chunks.drain(..) {
            out.extend(Arc::unwrap_or_clone(chunk));
        }
        self.chunk_ends.clear();
        self.len = 0;
        out
    }

    fn rebuild_ends(&mut self) {
        self.chunk_ends.clear();
        self.chunk_ends.reserve(self.chunks.len());
        let mut running = 0usize;
        for c in &self.chunks {
            running += c.len();
            self.chunk_ends.push(running);
        }
        self.len = running;
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&Excerpt) -> bool) {
        let mut changed = false;
        let mut i = 0usize;
        while i < self.chunks.len() {
            if self.chunks[i].iter().all(&mut keep) {
                i += 1;
                continue;
            }
            changed = true;
            let vec = Arc::make_mut(&mut self.chunks[i]);
            vec.retain(|ex| keep(ex));
            if vec.is_empty() {
                self.chunks.remove(i);
            } else {
                i += 1;
            }
        }
        if changed {
            self.rebuild_ends();
        }
    }

    pub fn insert_vec(&mut self, index: usize, items: Vec<Excerpt>) {
        if items.is_empty() {
            return;
        }
        let idx = index.min(self.len);
        if idx == self.len {
            self.chunks
                .reserve(items.len().div_ceil(EXCERPT_CHUNK_TARGET));
            let mut it = items.into_iter();
            while let Some(chunk) = buffer::take_chunk(&mut it, EXCERPT_CHUNK_TARGET) {
                self.chunks.push(Arc::new(chunk));
            }
            self.rebuild_ends();
            return;
        }
        let Some((ci, local)) = self.locate(idx) else {
            return;
        };
        let chunk_vec = Arc::make_mut(&mut self.chunks[ci]);
        chunk_vec.splice(local..local, items);
        if chunk_vec.len() > EXCERPT_CHUNK_SPLIT_LIMIT {
            let remaining = std::mem::take(chunk_vec);
            let total = remaining.len();
            let mut it = remaining.into_iter();
            *chunk_vec = buffer::take_chunk(&mut it, EXCERPT_CHUNK_TARGET).unwrap_or_default();
            let extra_count = total
                .saturating_sub(EXCERPT_CHUNK_TARGET)
                .div_ceil(EXCERPT_CHUNK_TARGET);
            let mut extra = Vec::with_capacity(extra_count);
            while let Some(chunk) = buffer::take_chunk(&mut it, EXCERPT_CHUNK_TARGET) {
                extra.push(Arc::new(chunk));
            }
            self.chunks.splice((ci + 1)..=ci, extra);
        }
        self.rebuild_ends();
    }

    /// Visits and mutates only chunks containing at least one excerpt matching `pred`.
    pub fn for_each_mut_matching(
        &mut self,
        pred: impl Fn(&Excerpt) -> bool,
        mut f: impl FnMut(&mut Excerpt),
    ) {
        for chunk_arc in &mut self.chunks {
            if chunk_arc.iter().any(&pred) {
                for ex in Arc::make_mut(chunk_arc) {
                    if pred(ex) {
                        f(ex);
                    }
                }
            }
        }
    }

    pub fn iter_slice_prefix(&self, count: usize) -> impl Iterator<Item = &Excerpt> {
        self.iter().take(count)
    }
}

impl Index<usize> for ExcerptList {
    type Output = Excerpt;

    #[inline]
    fn index(&self, index: usize) -> &Self::Output {
        self.get(index).expect("excerpt index out of bounds")
    }
}

impl IndexMut<usize> for ExcerptList {
    #[inline]
    fn index_mut(&mut self, index: usize) -> &mut Self::Output {
        self.get_mut(index).expect("excerpt index out of bounds")
    }
}

/// Iterator over borrowed [`Excerpt`] references in [`ExcerptList`].
#[derive(Debug, Clone)]
pub struct ExcerptIter<'a> {
    chunks: &'a [Arc<Vec<Excerpt>>],
    chunk_idx: usize,
    local_idx: usize,
    remaining: usize,
}

impl<'a> Iterator for ExcerptIter<'a> {
    type Item = &'a Excerpt;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while self.chunk_idx < self.chunks.len() {
            let chunk = &self.chunks[self.chunk_idx];
            if self.local_idx < chunk.len() {
                let item = &chunk[self.local_idx];
                self.local_idx += 1;
                self.remaining = self.remaining.saturating_sub(1);
                return Some(item);
            }
            self.chunk_idx += 1;
            self.local_idx = 0;
        }
        None
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl ExactSizeIterator for ExcerptIter<'_> {}
impl FusedIterator for ExcerptIter<'_> {}

impl<'a> IntoIterator for &'a ExcerptList {
    type Item = &'a Excerpt;
    type IntoIter = ExcerptIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Snapshot of a dirty full-file buffer prepared for asynchronous external saving (e.g. remote host).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedDirtySave {
    pub buffer_id: BufferId,
    pub file_path: Arc<str>,
    pub full_disk_path: Option<PathBuf>,
    pub version: u64,
    pub content: String,
}

/// Continuous virtual document composing multiple file diff excerpts into a single canvas.
#[derive(Debug, Clone, Default)]
pub struct MultiBuffer {
    pub buffers: BufferMap,
    buffers_by_path: Arc<HashMap<Arc<str>, Vec<BufferId>>>,
    dirty_buffers: HashSet<BufferId>,
    pub excerpts: ExcerptList,
    pub version: u64,
    pub base_directory: Option<PathBuf>,
    pub undo_manager: MultiBufferUndoManager,
    last_saved_timestamps: Arc<HashMap<Arc<str>, Instant>>,
    last_saved_disk_states: Arc<HashMap<Arc<str>, FileDiskState>>,
    last_edit_timestamps: Arc<HashMap<Arc<str>, Instant>>,
}

impl MultiBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_buffer(&mut self, buffer: Buffer) -> BufferId {
        let id = buffer.id;
        if let Some(state) = buffer.saved_disk_state {
            Arc::make_mut(&mut self.last_saved_disk_states)
                .insert(Arc::clone(&buffer.file_path), state);
        }
        if buffer.is_dirty {
            self.dirty_buffers.insert(id);
        }
        let ids = Arc::make_mut(&mut self.buffers_by_path)
            .entry(Arc::clone(&buffer.file_path))
            .or_default();
        if !ids.contains(&id) {
            ids.push(id);
        }
        self.buffers.insert(id, Arc::new(buffer));
        self.version = self.version.wrapping_add(1);
        id
    }

    pub fn buffer(&self, id: BufferId) -> Option<&Buffer> {
        self.buffers.get(&id).map(Arc::as_ref)
    }

    pub fn buffer_mut(&mut self, id: BufferId) -> Option<&mut Buffer> {
        self.version = self.version.wrapping_add(1);
        self.buffers.get_mut(&id).map(Arc::make_mut)
    }

    pub fn take_all_buffers(&mut self) -> Vec<Buffer> {
        self.version = self.version.wrapping_add(1);
        Arc::make_mut(&mut self.buffers_by_path).clear();
        self.dirty_buffers.clear();
        self.buffers
            .take_all()
            .into_iter()
            .map(|(_, arc)| Arc::unwrap_or_clone(arc))
            .collect()
    }

    pub fn buffer_for_path(&self, file_path: &str) -> Option<&Buffer> {
        if let Some(ids) = self.buffers_by_path.get(file_path) {
            for id in ids {
                if let Some(buf) = self.buffers.get(id) {
                    return Some(buf.as_ref());
                }
            }
        }
        self.buffers
            .values()
            .map(Arc::as_ref)
            .find(|b| b.file_path.as_ref() == file_path)
    }

    pub fn add_excerpt(&mut self, excerpt: Excerpt) {
        self.excerpts.push(excerpt);
        self.version = self.version.wrapping_add(1);
    }

    pub fn set_excerpts(&mut self, new_excerpts: Vec<Excerpt>) {
        self.excerpts = ExcerptList::from_vec(new_excerpts);
        self.version = self.version.wrapping_add(1);
    }

    pub fn clear(&mut self) {
        self.buffers.clear();
        Arc::make_mut(&mut self.buffers_by_path).clear();
        self.dirty_buffers.clear();
        self.excerpts.clear();
        self.undo_manager.clear();
        Arc::make_mut(&mut self.last_saved_timestamps).clear();
        Arc::make_mut(&mut self.last_saved_disk_states).clear();
        Arc::make_mut(&mut self.last_edit_timestamps).clear();
        self.version = self.version.wrapping_add(1);
    }

    pub fn mark_all_clean(&mut self) {
        self.dirty_buffers.clear();
        self.buffers.clear_all_dirty_flags();
    }

    pub fn has_dirty_buffers(&self) -> bool {
        !self.dirty_buffers.is_empty()
    }

    pub fn is_file_dirty(&self, file_path: &str) -> bool {
        if self.dirty_buffers.is_empty() {
            return false;
        }
        if let Some(ids) = self.buffers_by_path.get(file_path) {
            return ids
                .iter()
                .any(|id| self.buffers.get(id).is_some_and(|b| b.is_dirty));
        }
        self.buffers
            .values()
            .any(|b| b.file_path.as_ref() == file_path && b.is_dirty)
    }

    pub fn dirty_file_paths(&self) -> Vec<String> {
        if self.dirty_buffers.is_empty() {
            return Vec::new();
        }
        if self.dirty_buffers.len() == 1
            && let Some(&id) = self.dirty_buffers.iter().next()
        {
            return self
                .buffers
                .get(&id)
                .filter(|b| b.is_dirty)
                .map_or_default(|b| vec![b.file_path.to_string()]);
        }
        let mut seen: HashSet<Arc<str>> = HashSet::new();
        let mut out = Vec::new();
        for ex in &self.excerpts {
            if self.dirty_buffers.contains(&ex.buffer_id)
                && let Some(buf) = self.buffer(ex.buffer_id)
                && buf.is_dirty
                && seen.insert(Arc::clone(&buf.file_path))
            {
                out.push(buf.file_path.to_string());
            }
        }
        for &id in &self.dirty_buffers {
            if let Some(buf) = self.buffer(id)
                && buf.is_dirty
                && seen.insert(Arc::clone(&buf.file_path))
            {
                out.push(buf.file_path.to_string());
            }
        }
        out
    }

    /// Returns `(additions, deletions)` summed across full-file buffers for `file_path`, if any.
    pub fn full_file_diff_counts(&self, file_path: &str) -> Option<(usize, usize)> {
        let mut found = false;
        let mut adds = 0usize;
        let mut dels = 0usize;
        if let Some(ids) = self.buffers_by_path.get(file_path) {
            for id in ids {
                if let Some(buf) = self.buffers.get(id)
                    && buf.is_full_file
                {
                    found = true;
                    adds += buf.total_additions;
                    dels += buf.total_deletions;
                }
            }
            return found.then_some((adds, dels));
        }
        for buf in self.buffers.values() {
            if buf.file_path.as_ref() == file_path && buf.is_full_file {
                found = true;
                adds += buf.total_additions;
                dels += buf.total_deletions;
            }
        }
        found.then_some((adds, dels))
    }

    /// Updates [`Excerpt::file_status`] for all excerpts belonging to `file_path`.
    /// Returns `true` if any excerpt's status or hunk changed.
    pub fn set_file_status(&mut self, file_path: &str, status: FileDiffStatus) -> bool {
        let mut changed = false;
        let mut affected_buffers = Vec::new();
        let buffers = &self.buffers;
        self.excerpts.for_each_mut_matching(
            |ex| ex.file_path.as_ref() == file_path,
            |ex| {
                if ex.file_status != status {
                    ex.file_status = status;
                    changed = true;
                }
                if status == FileDiffStatus::Unmodified
                    && let Some(buf) = buffers.get(&ex.buffer_id)
                    && buf.is_full_file
                    && ex.buffer_range == (0..buf.line_count())
                    && buf.lines_match_baseline()
                    && ex.hunk.is_some()
                {
                    ex.hunk = None;
                    changed = true;
                    affected_buffers.push(ex.buffer_id);
                }
            },
        );
        if changed {
            for buf_id in affected_buffers {
                self.recompute_buffer_diff_counts(buf_id);
            }
            self.version = self.version.wrapping_add(1);
        }
        changed
    }

    pub fn record_self_edit(&mut self, file_path: &str) {
        let now = Instant::now();
        let map = Arc::make_mut(&mut self.last_edit_timestamps);
        if let Some(entry) = map.get_mut(file_path) {
            *entry = now;
        } else {
            map.insert(Arc::from(file_path), now);
        }
    }

    fn record_self_edit_arc(&mut self, file_path: &Arc<str>) {
        let now = Instant::now();
        let map = Arc::make_mut(&mut self.last_edit_timestamps);
        if let Some(entry) = map.get_mut(file_path.as_ref()) {
            *entry = now;
        } else {
            map.insert(Arc::clone(file_path), now);
        }
    }

    pub fn record_self_save(&mut self, file_path: &str, disk_state: Option<FileDiskState>) {
        self.record_self_save_arc(&Arc::from(file_path), disk_state);
    }

    fn record_self_save_arc(&mut self, file_path: &Arc<str>, disk_state: Option<FileDiskState>) {
        let now = Instant::now();
        let ts_map = Arc::make_mut(&mut self.last_saved_timestamps);
        if let Some(entry) = ts_map.get_mut(file_path.as_ref()) {
            *entry = now;
        } else {
            ts_map.insert(Arc::clone(file_path), now);
        }
        let states = Arc::make_mut(&mut self.last_saved_disk_states);
        if let Some(state) = disk_state {
            states.insert(Arc::clone(file_path), state);
        } else {
            states.remove(file_path.as_ref());
        }
    }

    /// Returns `true` if a filesystem change notification for `file_path` matches our own recent save,
    /// avoiding redundant snapshot reloads and cursor/scroll jumps.
    pub fn should_ignore_self_saved(&self, file_path: &str, full_path: &Path) -> bool {
        let recorded_state = self
            .last_saved_disk_states
            .get(file_path)
            .copied()
            .or_else(|| {
                self.buffer_for_path(file_path)
                    .and_then(|b| b.saved_disk_state)
            });
        let recently_saved = self
            .last_saved_timestamps
            .get(file_path)
            .is_some_and(|t| t.elapsed() < SELF_SAVE_GRACE_WINDOW);

        if !recently_saved && recorded_state.is_none() {
            return false;
        }

        match (recorded_state, FileDiskState::query(full_path)) {
            (Some(saved), Some(current)) => saved == current,
            (Some(_), None) => false,
            (None, _) => recently_saved,
        }
    }

    /// Saves all dirty buffers back to disk and updates `FileDiskState` snapshots.
    ///
    /// Returns `(saved_paths, errors)`.
    pub fn save_all_dirty_buffers(&mut self) -> (Vec<String>, Vec<(String, std::io::Error)>) {
        let dirty_ids: Vec<BufferId> = self.dirty_buffers.iter().copied().collect();
        let base_dir = self.base_directory.clone();
        let mut saved_paths = Vec::new();
        let mut errors = Vec::new();

        for id in dirty_ids {
            let Some(buf_arc) = self.buffers.get_mut(&id) else {
                self.dirty_buffers.remove(&id);
                continue;
            };
            let buf = Arc::make_mut(buf_arc);
            let file_path = Arc::clone(&buf.file_path);
            match buf.save_to_file(base_dir.as_deref()) {
                Ok(()) => {
                    let disk_state = buf.saved_disk_state;
                    self.dirty_buffers.remove(&id);
                    self.record_self_save_arc(&file_path, disk_state);
                    saved_paths.push(file_path.to_string());
                }
                Err(err) => {
                    errors.push((file_path.to_string(), err));
                }
            }
        }

        if !saved_paths.is_empty() {
            self.version = self.version.wrapping_add(1);
        }
        (saved_paths, errors)
    }

    /// Collects dirty full-file buffers with their current `version` and serialized text
    /// for asynchronous saving outside the local filesystem.
    pub fn prepare_external_saves(&self) -> Vec<PreparedDirtySave> {
        let mut out = Vec::with_capacity(self.dirty_buffers.len());
        for &id in &self.dirty_buffers {
            let Some(buf) = self.buffer(id) else {
                continue;
            };
            if !buf.is_dirty || !buf.is_full_file {
                continue;
            }
            out.push(PreparedDirtySave {
                buffer_id: id,
                file_path: Arc::clone(&buf.file_path),
                full_disk_path: buf.full_disk_path.clone(),
                version: buf.version,
                content: buf.full_text_for_save(),
            });
        }
        out
    }

    /// Marks `id` as saved if it is still dirty and at `expected_version`.
    /// Returns the buffer file path when cleared; returns `None` if further edits occurred in flight.
    pub fn mark_buffer_saved_by_id(
        &mut self,
        id: BufferId,
        expected_version: u64,
    ) -> Option<Arc<str>> {
        let should_mark = self
            .buffers
            .get(&id)
            .is_some_and(|b| b.is_dirty && b.version == expected_version);
        if !should_mark {
            return None;
        }
        let buf_arc = self.buffers.get_mut(&id)?;
        let buf = Arc::make_mut(buf_arc);
        let file_path = Arc::clone(&buf.file_path);
        buf.mark_saved(None);
        self.dirty_buffers.remove(&id);
        self.record_self_save_arc(&file_path, None);
        self.version = self.version.wrapping_add(1);
        Some(file_path)
    }

    /// Returns whether all excerpts for `file_path` are currently collapsed.
    pub fn is_file_collapsed(&self, file_path: &str) -> bool {
        let mut found = false;
        for ex in &self.excerpts {
            if ex.file_path.as_ref() == file_path {
                found = true;
                if !ex.is_collapsed {
                    return false;
                }
            }
        }
        found
    }

    /// Replaces the excerpts and buffers belonging to `file_path` while retaining
    /// the ordering and identities of all other files.
    pub fn replace_file(
        &mut self,
        file_path: &str,
        new_buffers: Vec<Buffer>,
        new_excerpts: Vec<Excerpt>,
    ) {
        let old_first_idx = self
            .excerpts
            .iter()
            .position(|e| e.file_path.as_ref() == file_path);
        let insertion_index = old_first_idx.unwrap_or_else(|| {
            self.excerpts
                .iter()
                .position(|e| e.file_path.as_ref() > file_path)
                .unwrap_or(self.excerpts.len())
        });

        let old_buffer_ids: Vec<BufferId> = self
            .excerpts
            .iter()
            .filter(|e| e.file_path.as_ref() == file_path)
            .map(|e| e.buffer_id)
            .collect();

        self.excerpts.retain(|e| e.file_path.as_ref() != file_path);
        let mut removed_ids = HashSet::new();
        for id in old_buffer_ids {
            let still_used = self.excerpts.iter().any(|e| e.buffer_id == id);
            if !still_used {
                if let Some(old_buf) = self.buffers.remove(&id) {
                    let by_path = Arc::make_mut(&mut self.buffers_by_path);
                    if let Some(ids) = by_path.get_mut(old_buf.file_path.as_ref()) {
                        ids.retain(|&bid| bid != id);
                        if ids.is_empty() {
                            by_path.remove(old_buf.file_path.as_ref());
                        }
                    }
                }
                self.dirty_buffers.remove(&id);
                removed_ids.insert(id);
            }
        }
        self.undo_manager.invalidate_buffers(&removed_ids);

        for buffer in new_buffers {
            if let Some(state) = buffer.saved_disk_state {
                Arc::make_mut(&mut self.last_saved_disk_states)
                    .insert(Arc::clone(&buffer.file_path), state);
            }
            if buffer.is_dirty {
                self.dirty_buffers.insert(buffer.id);
            }
            let ids = Arc::make_mut(&mut self.buffers_by_path)
                .entry(Arc::clone(&buffer.file_path))
                .or_default();
            if !ids.contains(&buffer.id) {
                ids.push(buffer.id);
            }
            self.buffers.insert(buffer.id, Arc::new(buffer));
        }

        let clamped_idx = insertion_index.min(self.excerpts.len());
        self.excerpts.insert_vec(clamped_idx, new_excerpts);
        self.version = self.version.wrapping_add(1);
    }

    /// Removes all excerpts and unused buffers belonging to `file_path`.
    pub fn remove_file(&mut self, file_path: &str) -> bool {
        let old_buffer_ids: Vec<BufferId> = self
            .excerpts
            .iter()
            .filter(|e| e.file_path.as_ref() == file_path)
            .map(|e| e.buffer_id)
            .collect();
        if old_buffer_ids.is_empty() {
            return false;
        }

        self.excerpts.retain(|e| e.file_path.as_ref() != file_path);
        let mut removed_ids = HashSet::new();
        for id in old_buffer_ids {
            let still_used = self.excerpts.iter().any(|e| e.buffer_id == id);
            if !still_used {
                if let Some(old_buf) = self.buffers.remove(&id) {
                    let by_path = Arc::make_mut(&mut self.buffers_by_path);
                    if let Some(ids) = by_path.get_mut(old_buf.file_path.as_ref()) {
                        ids.retain(|&bid| bid != id);
                        if ids.is_empty() {
                            by_path.remove(old_buf.file_path.as_ref());
                        }
                    }
                }
                self.dirty_buffers.remove(&id);
                removed_ids.insert(id);
            }
        }
        self.undo_manager.invalidate_buffers(&removed_ids);
        self.version = self.version.wrapping_add(1);
        true
    }

    /// Promotes a lazy diff-hunk buffer (`is_full_file == false`) into a full-file buffer
    /// backed by disk (or synthesized in-memory when no disk file exists).
    pub fn promote_buffer_to_full_file(&mut self, buffer_id: BufferId) -> bool {
        let Some(buf_arc) = self.buffers.get(&buffer_id) else {
            return false;
        };
        if buf_arc.is_full_file {
            return true;
        }

        let resolved_path = buf_arc.resolve_disk_path(self.base_directory.as_deref());
        let start_line_number = buf_arc.start_line_number;
        let has_trailing_nl_fallback = buf_arc.has_trailing_newline;
        let is_lazy_diff = buf_arc.is_lazy_diff();
        let disk_content = match resolved_path.as_deref() {
            Some(p) => {
                let Ok(content) = std::fs::read_to_string(p) else {
                    return false;
                };
                Some(content)
            }
            None => None,
        };

        let excerpt_indices: Vec<usize> = self
            .excerpts
            .iter()
            .enumerate()
            .filter_map(|(idx, ex)| (ex.buffer_id == buffer_id).then_some(idx))
            .collect();

        if let Some(content) = disk_content {
            let (disk_flat, has_trailing_newline) = FlatLines::from_owned_string(content);
            let disk_flat = disk_flat.ensure_non_empty();
            let disk_len = disk_flat.len();
            let storage_chunks = ChunkedLines::from_flat(disk_flat.clone());
            let disk_state = resolved_path.as_deref().and_then(FileDiskState::query);

            let mut hunk_patches: Vec<(usize, usize, Vec<String>)> = Vec::new();
            for &idx in &excerpt_indices {
                if let Some(ref hunk) = self.excerpts[idx].hunk {
                    let start_row = hunk.new_range.start.saturating_sub(1);
                    let editable_len = hunk.editable_line_count();
                    let old_lines: Vec<String> = hunk
                        .lines()
                        .filter(|l| l.kind != DiffLineKind::Added)
                        .map(|l| l.text.to_string())
                        .collect();
                    hunk_patches.push((start_row, editable_len, old_lines));
                }
            }

            let baseline = if hunk_patches.is_empty() {
                BaselineLines::Flat(disk_flat)
            } else {
                let mut baseline_chunks = ChunkedLines::from_flat(disk_flat);
                hunk_patches.sort_by_key(|a| std::cmp::Reverse(a.0));
                for (start_row, editable_len, old_lines) in hunk_patches {
                    let start = start_row.min(baseline_chunks.len());
                    let end = (start + editable_len).min(baseline_chunks.len());
                    baseline_chunks.splice_line_range(start..end, old_lines);
                }
                BaselineLines::Chunked(baseline_chunks)
            };

            // Remap all excerpts pointing to `buffer_id` into full-file coordinates.
            for &idx in &excerpt_indices {
                if let Some(ex) = self.excerpts.get_mut(idx) {
                    if let Some(ref hunk) = ex.hunk {
                        let start = hunk.new_range.start.saturating_sub(1).min(disk_len);
                        let end = (start + hunk.editable_line_count()).min(disk_len);
                        ex.buffer_range = start..end;
                    } else {
                        let start = (start_line_number.saturating_sub(1) + ex.buffer_range.start)
                            .min(disk_len);
                        let end = (start + ex.buffer_range.len()).min(disk_len);
                        ex.buffer_range = start..end;
                    }
                }
            }

            if let Some(buf_mut) = self.buffers.get_mut(&buffer_id).map(Arc::make_mut) {
                buf_mut.promote_to_full_file_chunked(
                    storage_chunks,
                    baseline,
                    has_trailing_newline,
                    resolved_path,
                    disk_state,
                );
                if let Some(state) = disk_state {
                    Arc::make_mut(&mut self.last_saved_disk_states)
                        .insert(Arc::clone(&buf_mut.file_path), state);
                }
            }
        } else {
            // In-memory fallback (e.g. unit tests without files on disk).
            let mut new_lines = Vec::new();
            let mut baseline_lines = Vec::new();
            let mut running = 0usize;
            for &idx in &excerpt_indices {
                let Some(ex) = self.excerpts.get(idx) else {
                    continue;
                };
                if let Some(hunk) = ex.hunk.clone() {
                    let editable_start = running;
                    for hl in hunk.lines() {
                        if hl.kind != DiffLineKind::Deleted {
                            new_lines.push(hl.text.to_string());
                            running += 1;
                        }
                        if hl.kind != DiffLineKind::Added {
                            baseline_lines.push(hl.text.to_string());
                        }
                    }
                    if let Some(ex_mut) = self.excerpts.get_mut(idx) {
                        ex_mut.buffer_range = editable_start..running;
                    }
                } else if let Some(buf_ref) = self.buffers.get(&buffer_id) {
                    let slice_start = running;
                    let range = ex.buffer_range.start.min(buf_ref.line_count())
                        ..ex.buffer_range.end.min(buf_ref.line_count());
                    for line in buf_ref.lines_iter_range(range) {
                        new_lines.push(line.to_string());
                        baseline_lines.push(line.to_string());
                        running += 1;
                    }
                    if let Some(ex_mut) = self.excerpts.get_mut(idx) {
                        ex_mut.buffer_range = slice_start..running;
                    }
                }
            }

            if new_lines.is_empty()
                && !is_lazy_diff
                && let Some(buf_ref) = self.buffers.get(&buffer_id)
                && !buf_ref.is_empty()
            {
                new_lines = buf_ref.lines_vec();
                baseline_lines = buf_ref.baseline_lines_vec();
            }

            if let Some(buf_mut) = self.buffers.get_mut(&buffer_id).map(Arc::make_mut) {
                buf_mut.promote_to_full_file(
                    new_lines,
                    baseline_lines,
                    has_trailing_nl_fallback,
                    resolved_path,
                    None,
                );
            }
        }

        self.version = self.version.wrapping_add(1);
        true
    }

    /// Replaces `start..end` in `buffer_id`, promoting a hunk buffer if needed,
    /// updating excerpts & diff hunks, and returning the recorded [`TextEdit`].
    pub fn replace_buffer_range(
        &mut self,
        buffer_id: BufferId,
        start: BufferPoint,
        end: BufferPoint,
        replacement: &str,
    ) -> Option<TextEdit> {
        if !self.promote_buffer_to_full_file(buffer_id) {
            return None;
        }
        let (
            s,
            e,
            old_text,
            new_text,
            inserted_range,
            file_path,
            is_dirty,
            matched_baseline_before,
        ) = {
            let buf = self.buffers.get_mut(&buffer_id).map(Arc::make_mut)?;
            let matched_baseline_before = buf.is_full_file
                && buf.total_additions == 0
                && buf.total_deletions == 0
                && buf.lines_match_baseline();
            let a = buf.clamp_point(start);
            let b = buf.clamp_point(end);
            let (s, e) = if a <= b { (a, b) } else { (b, a) };
            let old_text = buf.text_in_range(s, e);
            let new_text = if replacement.contains('\r') {
                replacement.replace("\r\n", "\n").replace('\r', "\n")
            } else {
                replacement.to_string()
            };
            let inserted_range = buf.replace(s, e, &new_text);
            (
                s,
                e,
                old_text,
                new_text,
                inserted_range,
                Arc::clone(&buf.file_path),
                buf.is_dirty,
                matched_baseline_before,
            )
        };
        if is_dirty {
            self.dirty_buffers.insert(buffer_id);
        } else {
            self.dirty_buffers.remove(&buffer_id);
        }

        self.update_excerpts_after_edit(
            buffer_id,
            s,
            e,
            inserted_range.end,
            matched_baseline_before,
        );
        self.recompute_buffer_diff_counts(buffer_id);
        self.record_self_edit_arc(&file_path);
        self.version = self.version.wrapping_add(1);

        Some(TextEdit {
            buffer_id,
            range: inserted_range,
            old_range: Some(s..e),
            old_text,
            new_text,
        })
    }

    /// Re-applies edits after an undo or redo transaction without pushing back onto undo history.
    pub fn undo(&mut self) -> Option<Arc<EditTransaction>> {
        let tx = self.undo_manager.pop_undo()?;
        for edit in tx.edits.iter().rev() {
            if !self.promote_buffer_to_full_file(edit.buffer_id) {
                continue;
            }
            let (s, e, inserted, file_path, is_dirty, matched_baseline_before) = {
                let Some(buf) = self.buffers.get_mut(&edit.buffer_id).map(Arc::make_mut) else {
                    continue;
                };
                let matched_baseline_before = buf.is_full_file
                    && buf.total_additions == 0
                    && buf.total_deletions == 0
                    && buf.lines_match_baseline();
                let s = buf.clamp_point(edit.range.start);
                let e = buf.clamp_point(edit.range.end);
                let (s, e) = if s <= e { (s, e) } else { (e, s) };
                let inserted = buf.replace(s, e, &edit.old_text);
                (
                    s,
                    e,
                    inserted,
                    Arc::clone(&buf.file_path),
                    buf.is_dirty,
                    matched_baseline_before,
                )
            };
            if is_dirty {
                self.dirty_buffers.insert(edit.buffer_id);
            } else {
                self.dirty_buffers.remove(&edit.buffer_id);
            }
            self.update_excerpts_after_edit(
                edit.buffer_id,
                s,
                e,
                inserted.end,
                matched_baseline_before,
            );
            self.recompute_buffer_diff_counts(edit.buffer_id);
            self.record_self_edit_arc(&file_path);
        }
        self.version = self.version.wrapping_add(1);
        Some(tx)
    }

    pub fn redo(&mut self) -> Option<Arc<EditTransaction>> {
        let tx = self.undo_manager.pop_redo()?;
        for edit in &tx.edits {
            if !self.promote_buffer_to_full_file(edit.buffer_id) {
                continue;
            }
            let target_range = edit
                .old_range
                .clone()
                .unwrap_or(edit.range.start..edit.range.start);
            let (s, e, inserted, file_path, is_dirty, matched_baseline_before) = {
                let Some(buf) = self.buffers.get_mut(&edit.buffer_id).map(Arc::make_mut) else {
                    continue;
                };
                let matched_baseline_before = buf.is_full_file
                    && buf.total_additions == 0
                    && buf.total_deletions == 0
                    && buf.lines_match_baseline();
                let s = buf.clamp_point(target_range.start);
                let e = buf.clamp_point(target_range.end);
                let (s, e) = if s <= e { (s, e) } else { (e, s) };
                let inserted = buf.replace(s, e, &edit.new_text);
                (
                    s,
                    e,
                    inserted,
                    Arc::clone(&buf.file_path),
                    buf.is_dirty,
                    matched_baseline_before,
                )
            };
            if is_dirty {
                self.dirty_buffers.insert(edit.buffer_id);
            } else {
                self.dirty_buffers.remove(&edit.buffer_id);
            }
            self.update_excerpts_after_edit(
                edit.buffer_id,
                s,
                e,
                inserted.end,
                matched_baseline_before,
            );
            self.recompute_buffer_diff_counts(edit.buffer_id);
            self.record_self_edit_arc(&file_path);
        }
        self.version = self.version.wrapping_add(1);
        Some(tx)
    }

    fn update_excerpts_after_edit(
        &mut self,
        buffer_id: BufferId,
        old_start: BufferPoint,
        old_end: BufferPoint,
        new_end: BufferPoint,
        matched_baseline_before: bool,
    ) {
        let Some(buf_arc) = self.buffers.get(&buffer_id) else {
            return;
        };
        let buf_len = buf_arc.line_count();
        let is_full_file = buf_arc.is_full_file;
        let line_delta: isize = new_end.row as isize - old_end.row as isize;

        self.excerpts.for_each_mut_matching(
            |ex| ex.buffer_id == buffer_id,
            |ex| {
                if old_end.row < ex.buffer_range.start {
                    if line_delta != 0 {
                        let next_start = (ex.buffer_range.start as isize + line_delta)
                            .clamp(0, buf_len as isize)
                            as usize;
                        let next_end = (ex.buffer_range.end as isize + line_delta)
                            .clamp(next_start as isize, buf_len as isize)
                            as usize;
                        ex.buffer_range = next_start..next_end;
                        if let Some(ref mut hunk_arc) = ex.hunk {
                            Arc::make_mut(hunk_arc).shift_new_lines(line_delta);
                        }
                    }
                    return;
                }

                let was_empty = ex.buffer_range.is_empty();
                if old_start.row < ex.buffer_range.end
                    || (was_empty && old_start.row == ex.buffer_range.start)
                {
                    let next_end = if was_empty && buf_len > 0 {
                        let grown =
                            ex.buffer_range.start + new_end.row.saturating_sub(old_end.row) + 1;
                        grown.min(buf_len)
                    } else {
                        (ex.buffer_range.end as isize + line_delta)
                            .clamp(ex.buffer_range.start as isize, buf_len as isize)
                            as usize
                    };
                    ex.buffer_range = ex.buffer_range.start..next_end;
                    let covers_full_buffer = is_full_file
                        && ex.buffer_range.start == 0
                        && ex.buffer_range.end == buf_len;

                    if let Some(ref mut hunk_arc) = ex.hunk {
                        if hunk_arc.is_sparse() {
                            let outcome = Arc::make_mut(hunk_arc).apply_sparse_edit(
                                buf_arc,
                                old_start.row,
                                old_end.row,
                                new_end.row,
                                ex.buffer_range.clone(),
                            );
                            if covers_full_buffer
                                && outcome
                                    == Some(sparse_hunk::SparseEditOutcome::CollapsedToBaseline)
                            {
                                ex.hunk = None;
                            }
                        } else {
                            let hunk_old_matches_slice = hunk_arc
                                .lines()
                                .filter(|l| l.kind != DiffLineKind::Added)
                                .map(|l| l.text)
                                .eq(buf_arc.lines_iter_range(ex.buffer_range.clone()));
                            if covers_full_buffer
                                && (hunk_old_matches_slice
                                    || (ex.file_status == FileDiffStatus::Unmodified
                                        && buf_arc.lines_match_baseline()))
                            {
                                ex.hunk = None;
                            } else if !hunk_old_matches_slice
                                && line_delta == 0
                                && hunk_arc.editable_line_count() == ex.buffer_range.len()
                            {
                                let new_hunk = refresh_stable_hunk_presentation(
                                    hunk_arc,
                                    buf_arc.lines_iter_range(ex.buffer_range.clone()),
                                    ex.buffer_range.start,
                                );
                                *hunk_arc = Arc::new(new_hunk);
                            } else {
                                let old_start_lineno = hunk_arc.old_range.start.max(1);
                                let new_start_lineno = ex.buffer_range.start + 1;
                                let (new_hunk, _, _) = compute_hunk_from_line_iters(
                                    hunk_arc
                                        .lines()
                                        .filter(|l| l.kind != DiffLineKind::Added)
                                        .map(|l| l.text),
                                    old_start_lineno,
                                    buf_arc.lines_iter_range(ex.buffer_range.clone()),
                                    new_start_lineno,
                                );
                                *hunk_arc = Arc::new(new_hunk);
                            }
                        }
                    } else if covers_full_buffer {
                        if !matches!(buf_arc.baseline(), BaselineLines::None) {
                            let new_hunk = if matched_baseline_before {
                                DiffHunk::from_first_edit_sparse(
                                    buf_arc,
                                    old_start.row,
                                    old_end.row,
                                    new_end.row,
                                    line_delta,
                                )
                            } else {
                                DiffHunk::from_full_diff_sparse(buf_arc)
                            };
                            if let Some(new_hunk) = new_hunk {
                                ex.hunk = Some(Arc::new(new_hunk));
                            }
                        } else if !buf_arc.range_matches_baseline(ex.buffer_range.clone()) {
                            let (new_hunk, _, _) = compute_hunk_from_line_iters(
                                buf_arc.baseline_iter(),
                                1,
                                buf_arc.lines_iter_range(ex.buffer_range.clone()),
                                1,
                            );
                            ex.hunk = Some(Arc::new(new_hunk));
                        }
                    }
                }
            },
        );
    }

    fn recompute_buffer_diff_counts(&mut self, buffer_id: BufferId) {
        let mut has_hunks = false;
        let mut adds = 0usize;
        let mut dels = 0usize;
        let is_full_file = self.buffers.get(&buffer_id).is_some_and(|b| b.is_full_file);
        for ex in &self.excerpts {
            if ex.buffer_id != buffer_id {
                continue;
            }
            if let Some(ref hunk) = ex.hunk {
                has_hunks = true;
                let (h_adds, h_dels) = hunk.diff_counts();
                adds += h_adds;
                dels += h_dels;
            }
        }
        if (has_hunks || is_full_file)
            && let Some(buf) = self.buffers.get_mut(&buffer_id).map(Arc::make_mut)
        {
            buf.total_additions = adds;
            buf.total_deletions = dels;
        }
    }

    /// Total continuous logical rows across all active excerpts.
    pub fn total_lines(&self) -> usize {
        self.excerpts.iter().map(Excerpt::line_count).sum()
    }

    /// Resolves a [`MultiBufferRow`] to its corresponding [`Excerpt`] and row within the underlying [`Buffer`].
    pub fn location_for_mb_row(&self, mb_row: MultiBufferRow) -> Option<ExcerptLocation> {
        let mut current_mb_row = 0;

        for (idx, excerpt) in self.excerpts.iter().enumerate() {
            let count = excerpt.line_count();
            if mb_row >= current_mb_row && mb_row < current_mb_row + count {
                let offset = mb_row - current_mb_row;
                let buffer_row = excerpt.buffer_range.start + offset;
                return Some(ExcerptLocation::new(
                    idx,
                    excerpt.buffer_id,
                    Arc::clone(&excerpt.file_path),
                    buffer_row,
                    0,
                ));
            }
            current_mb_row += count;
        }

        None
    }

    /// Resolves a [`MultiBufferPoint`] to an [`ExcerptLocation`] with column precision.
    pub fn location_for_point(&self, point: MultiBufferPoint) -> Option<ExcerptLocation> {
        let mut loc = self.location_for_mb_row(point.row)?;
        loc.buffer_column = point.col;
        Some(loc)
    }

    /// Converts an [`Excerpt`] index and buffer row to the continuous [`MultiBufferRow`].
    pub fn mb_row_for_location(
        &self,
        excerpt_idx: usize,
        buffer_row: usize,
    ) -> Option<MultiBufferRow> {
        if excerpt_idx >= self.excerpts.len() {
            return None;
        }

        let mut current_mb_row = 0;
        for excerpt in self.excerpts.iter_slice_prefix(excerpt_idx) {
            current_mb_row += excerpt.line_count();
        }

        let excerpt = &self.excerpts[excerpt_idx];
        if !excerpt.buffer_range.contains(&buffer_row) || excerpt.is_collapsed {
            return None;
        }

        let offset = buffer_row - excerpt.buffer_range.start;
        Some(current_mb_row + offset)
    }

    /// Retrieves text of a single line at the given [`MultiBufferRow`].
    pub fn line_at(&self, mb_row: MultiBufferRow) -> Option<&str> {
        let loc = self.location_for_mb_row(mb_row)?;
        let buf = self.buffer(loc.buffer_id)?;
        buf.line(loc.buffer_row)
    }

    /// Expands the excerpt at the given index upwards and/or downwards.
    ///
    /// Lazily promotes diff-slice buffers (`!is_full_file`) from disk first so context
    /// lines outside the hunk are materialized into the buffer and diff hunk.
    pub fn expand_excerpt(&mut self, excerpt_idx: usize, up: usize, down: usize) -> (usize, usize) {
        if excerpt_idx >= self.excerpts.len() {
            return (0, 0);
        }

        let buffer_id = self.excerpts[excerpt_idx].buffer_id;
        let base_dir = self.base_directory.as_deref();
        let (was_full, has_disk_backing) = match self.buffer(buffer_id) {
            Some(b) => (
                b.is_full_file,
                b.is_full_file || b.resolve_disk_path(base_dir).is_some(),
            ),
            None => return (0, 0),
        };
        if !has_disk_backing {
            return (0, 0);
        }
        if !was_full && !self.promote_buffer_to_full_file(buffer_id) {
            return (0, 0);
        }
        let did_promote = !was_full;
        let excerpts_before = self.excerpts.len();
        let Some(buf_arc) = self.buffers.get(&buffer_id) else {
            return (0, 0);
        };
        let buf_line_count = buf_arc.line_count();

        let cur_range = self.excerpts[excerpt_idx].buffer_range.clone();
        let cur_collapsed = self.excerpts[excerpt_idx].is_collapsed;
        let cur_file_path = Arc::clone(&self.excerpts[excerpt_idx].file_path);
        let min_row = excerpt_idx
            .checked_sub(1)
            .and_then(|pi| self.excerpts.get(pi))
            .filter(|prev| {
                prev.buffer_id == buffer_id
                    && prev.file_path == cur_file_path
                    && prev.is_collapsed == cur_collapsed
                    && prev.buffer_range.end <= cur_range.start
            })
            .map_or(0, |prev| prev.buffer_range.end);
        let max_row = self
            .excerpts
            .get(excerpt_idx + 1)
            .filter(|next| {
                next.buffer_id == buffer_id
                    && next.file_path == cur_file_path
                    && next.is_collapsed == cur_collapsed
                    && next.buffer_range.start >= cur_range.end
            })
            .map_or(buf_line_count, |next| {
                next.buffer_range.start.min(buf_line_count)
            });

        let mut added_up = 0;
        let mut added_down = 0;

        let Some(excerpt) = self.excerpts.get_mut(excerpt_idx) else {
            return (0, 0);
        };
        if up > 0 {
            let old_lower = excerpt.buffer_range.start;
            added_up = excerpt.expand_up(up, min_row);
            let new_lower = excerpt.buffer_range.start;
            if added_up > 0
                && let Some(ref mut hunk_arc) = excerpt.hunk
            {
                let hunk = Arc::make_mut(hunk_arc);
                let hunk_new_start = hunk.new_range.start;
                let hunk_old_start = hunk.old_range.start;
                hunk.prepend_unchanged_lines(
                    added_up * 32,
                    (new_lower..old_lower).map(|r| {
                        let text = buf_arc.line(r).unwrap_or("");
                        let new_num = r + 1;
                        let offset = hunk_new_start.saturating_sub(new_num);
                        let old_num = hunk_old_start.saturating_sub(offset).max(1);
                        (text, old_num, new_num)
                    }),
                    new_lower + 1,
                    added_up,
                );
            }
        }
        if down > 0 {
            let old_upper = excerpt.buffer_range.end;
            added_down = excerpt.expand_down(down, max_row);
            let new_upper = excerpt.buffer_range.end;
            if added_down > 0
                && let Some(ref mut hunk_arc) = excerpt.hunk
            {
                let hunk = Arc::make_mut(hunk_arc);
                let hunk_new_end = hunk.new_range.end;
                let hunk_old_end = hunk.old_range.end;
                hunk.append_unchanged_lines(
                    added_down * 32,
                    (old_upper..new_upper).map(|r| {
                        let text = buf_arc.line(r).unwrap_or("");
                        let new_num = r + 1;
                        let offset = new_num.saturating_sub(hunk_new_end);
                        let old_num = (hunk_old_end + offset).max(1);
                        (text, old_num, new_num)
                    }),
                    new_upper + 1,
                    added_down,
                );
            }
        }

        self.merge_adjacent_excerpts();
        let did_merge = self.excerpts.len() != excerpts_before;
        if did_promote || added_up > 0 || added_down > 0 || did_merge {
            self.version = self.version.wrapping_add(1);
        }
        (added_up, added_down)
    }

    /// Fully expands excerpt (and any sibling excerpts of the same file buffer) to cover the entire buffer.
    pub fn expand_excerpt_all(&mut self, excerpt_idx: usize) -> (usize, usize) {
        if excerpt_idx >= self.excerpts.len() {
            return (0, 0);
        }

        let buffer_id = self.excerpts[excerpt_idx].buffer_id;
        let is_collapsed = self.excerpts[excerpt_idx].is_collapsed;
        let base_dir = self.base_directory.as_deref();
        let (was_full, has_disk_backing) = match self.buffer(buffer_id) {
            Some(b) => (
                b.is_full_file,
                b.is_full_file || b.resolve_disk_path(base_dir).is_some(),
            ),
            None => return (0, 0),
        };
        if !has_disk_backing {
            return (0, 0);
        }
        let start_version = self.version;
        if !was_full && !self.promote_buffer_to_full_file(buffer_id) {
            return (0, 0);
        }
        let did_promote = !was_full;

        let buf_line_count = self.buffer(buffer_id).map_or(0, Buffer::line_count);
        if buf_line_count == 0 {
            return (0, 0);
        }

        if !is_collapsed {
            let mut total_up = 0usize;
            let mut total_down = 0usize;
            while let Some(first_pos) = self
                .excerpts
                .iter()
                .position(|ex| ex.buffer_id == buffer_id && !ex.is_collapsed)
            {
                let next_start = self
                    .excerpts
                    .get(first_pos + 1)
                    .filter(|ex| ex.buffer_id == buffer_id && !ex.is_collapsed)
                    .map(|ex| ex.buffer_range.start);
                if let Some(next_s) = next_start {
                    let cur_end = self.excerpts[first_pos].buffer_range.end;
                    if next_s > cur_end {
                        let (_, d) = self.expand_excerpt(first_pos, 0, next_s - cur_end);
                        total_down += d;
                        continue;
                    }
                    let before = self.excerpts.len();
                    self.merge_adjacent_excerpts();
                    if self.excerpts.len() < before {
                        continue;
                    }
                    break;
                }
                let up = self.excerpts[first_pos].buffer_range.start;
                let down = buf_line_count.saturating_sub(self.excerpts[first_pos].buffer_range.end);
                let (u, d) = self.expand_excerpt(first_pos, up, down);
                total_up += u;
                total_down += d;
                break;
            }
            if did_promote && self.version == start_version {
                self.version = self.version.wrapping_add(1);
            }
            return (total_up, total_down);
        }

        let excerpt = &self.excerpts[excerpt_idx];
        let up = excerpt.buffer_range.start;
        let down = buf_line_count.saturating_sub(excerpt.buffer_range.end);
        self.expand_excerpt(excerpt_idx, up, down)
    }

    /// Toggles collapsed state for all excerpts of a file.
    pub fn toggle_collapse(&mut self, excerpt_idx: usize) {
        if excerpt_idx >= self.excerpts.len() {
            return;
        }

        let target_file = Arc::clone(&self.excerpts[excerpt_idx].file_path);
        let target_buffer_id = self.excerpts[excerpt_idx].buffer_id;
        let new_state = !self.excerpts[excerpt_idx].is_collapsed;

        self.excerpts.for_each_mut_matching(
            |ex| ex.buffer_id == target_buffer_id || ex.file_path == target_file,
            |ex| ex.is_collapsed = new_state,
        );
        self.version = self.version.wrapping_add(1);
    }

    pub fn toggle_collapse_file(&mut self, file_path: &str) {
        if let Some(idx) = self
            .excerpts
            .iter()
            .position(|e| e.file_path.as_ref() == file_path)
        {
            self.toggle_collapse(idx);
        }
    }

    pub fn collapse_all(&mut self) {
        self.excerpts
            .for_each_mut_matching(|ex| !ex.is_collapsed, |ex| ex.is_collapsed = true);
        self.version = self.version.wrapping_add(1);
    }

    pub fn expand_all(&mut self) {
        self.excerpts
            .for_each_mut_matching(|ex| ex.is_collapsed, |ex| ex.is_collapsed = false);
        self.version = self.version.wrapping_add(1);
    }

    /// Merges contiguous or overlapping excerpts of the same file buffer.
    pub fn merge_adjacent_excerpts(&mut self) {
        if self.excerpts.len() <= 1 {
            return;
        }

        let can_merge_pair = |a: &Excerpt, b: &Excerpt| -> bool {
            if a.file_path != b.file_path
                || a.buffer_id != b.buffer_id
                || a.is_collapsed != b.is_collapsed
            {
                return false;
            }
            if a.hunk.is_none() && b.hunk.is_none() {
                !(b.buffer_range.start > a.buffer_range.end.saturating_add(2)
                    || a.buffer_range.start > b.buffer_range.end.saturating_add(2))
            } else if a.hunk.is_some()
                && b.hunk.is_some()
                && b.buffer_range.start >= a.buffer_range.end
            {
                let gap = b.buffer_range.start - a.buffer_range.end;
                gap <= 2
                    && self
                        .buffers
                        .get(&a.buffer_id)
                        .is_some_and(|buf| buf.is_full_file)
            } else {
                false
            }
        };

        let mut any_merge = false;
        let mut iter = self.excerpts.iter();
        if let Some(mut prev) = iter.next() {
            for curr in iter {
                if can_merge_pair(prev, curr) {
                    any_merge = true;
                    break;
                }
                prev = curr;
            }
        }
        if !any_merge {
            return;
        }

        let raw = self.excerpts.take_vec();
        let mut merged: Vec<Excerpt> = Vec::with_capacity(raw.len());
        for excerpt in raw {
            if let Some(last) = merged.last_mut()
                && last.file_path == excerpt.file_path
                && last.buffer_id == excerpt.buffer_id
                && last.is_collapsed == excerpt.is_collapsed
            {
                if last.hunk.is_none() && excerpt.hunk.is_none() {
                    let disjoint = excerpt.buffer_range.start
                        > last.buffer_range.end.saturating_add(2)
                        || last.buffer_range.start > excerpt.buffer_range.end.saturating_add(2);
                    if !disjoint {
                        let combined_start =
                            last.buffer_range.start.min(excerpt.buffer_range.start);
                        let combined_end = last.buffer_range.end.max(excerpt.buffer_range.end);
                        last.buffer_range = combined_start..combined_end;
                        continue;
                    }
                } else if let (Some(h1), Some(h2)) = (&last.hunk, &excerpt.hunk)
                    && excerpt.buffer_range.start >= last.buffer_range.end
                {
                    let gap = excerpt.buffer_range.start - last.buffer_range.end;
                    if gap <= 2
                        && let Some(buf) = self.buffers.get(&last.buffer_id)
                        && buf.is_full_file
                    {
                        let new_hunk = DiffHunk::merge_with(
                            h1,
                            (last.buffer_range.end..excerpt.buffer_range.start).map(|r| {
                                let text = buf.line(r).unwrap_or("");
                                let new_num = r + 1;
                                let offset = new_num.saturating_sub(h1.new_range.end);
                                let old_num = (h1.old_range.end + offset).max(1);
                                (text, old_num, new_num)
                            }),
                            h2,
                        );
                        last.buffer_range = last.buffer_range.start
                            ..last.buffer_range.end.max(excerpt.buffer_range.end);
                        last.hunk = Some(Arc::new(new_hunk));
                        continue;
                    }
                }
            }
            merged.push(excerpt);
        }
        self.excerpts = ExcerptList::from_vec(merged);
    }
}

/// Updates hunk line statuses without rebuilding full histogram diff when line count hasn't
/// changed (`line_delta == 0`).
///
/// Splits edited `Unchanged` lines into `Deleted` + `Added`, updates modified `Added` text,
/// and restores matching `Deleted` + `Added` pairs back to `Unchanged`, then refreshes word diffs.
#[allow(clippy::many_single_char_names)]
fn refresh_stable_hunk_presentation<'a>(
    hunk: &'a DiffHunk,
    mut new_slice: impl Iterator<Item = &'a str>,
    buffer_start_row: usize,
) -> DiffHunk {
    #[derive(Clone, Copy)]
    struct StageItem<'s> {
        kind: DiffLineKind,
        text: &'s str,
        old_lineno: Option<usize>,
        new_lineno: Option<usize>,
    }

    let mut updated = Vec::with_capacity(hunk.line_count() + 2);
    let mut editable_idx = 0usize;
    let mut total_bytes = 0usize;

    for hl in hunk.lines() {
        match hl.kind {
            DiffLineKind::Deleted | DiffLineKind::Header => {
                total_bytes += hl.text.len();
                updated.push(StageItem {
                    kind: hl.kind,
                    text: hl.text,
                    old_lineno: hl.old_lineno,
                    new_lineno: hl.new_lineno,
                });
            }
            DiffLineKind::Added => {
                let text = new_slice.next().unwrap_or("");
                total_bytes += text.len();
                updated.push(StageItem {
                    kind: DiffLineKind::Added,
                    text,
                    old_lineno: None,
                    new_lineno: Some(buffer_start_row + editable_idx + 1),
                });
                editable_idx += 1;
            }
            DiffLineKind::Unchanged => {
                let new_text = new_slice.next().unwrap_or("");
                let new_lineno = buffer_start_row + editable_idx + 1;
                if hl.text == new_text {
                    total_bytes += new_text.len();
                    updated.push(StageItem {
                        kind: DiffLineKind::Unchanged,
                        text: new_text,
                        old_lineno: hl.old_lineno,
                        new_lineno: Some(new_lineno),
                    });
                } else {
                    total_bytes += hl.text.len() + new_text.len();
                    updated.push(StageItem {
                        kind: DiffLineKind::Deleted,
                        text: hl.text,
                        old_lineno: hl.old_lineno,
                        new_lineno: None,
                    });
                    updated.push(StageItem {
                        kind: DiffLineKind::Added,
                        text: new_text,
                        old_lineno: None,
                        new_lineno: Some(new_lineno),
                    });
                }
                editable_idx += 1;
            }
        }
    }

    let push_str = |buf: &mut String, s: &str| -> (usize, usize) {
        let start = buf.len();
        buf.push_str(s);
        let end = buf.len();
        (start, end)
    };

    // Re-collapse 1-to-1 Deleted + Added blocks whose text matches again (e.g. after undo).
    let mut normalized_text = String::with_capacity(total_bytes);
    let mut normalized_metas = Vec::with_capacity(updated.len());
    let mut i = 0usize;
    while i < updated.len() {
        if updated[i].kind == DiffLineKind::Deleted {
            let del_start = i;
            while i < updated.len() && updated[i].kind == DiffLineKind::Deleted {
                i += 1;
            }
            let del_end = i;
            let add_start = i;
            while i < updated.len() && updated[i].kind == DiffLineKind::Added {
                i += 1;
            }
            let add_end = i;

            let del_count = del_end - del_start;
            let add_count = add_end - add_start;
            let pair_count = del_count.min(add_count);
            if del_count == add_count && del_count > 0 {
                let mut all_equal = true;
                for k in 0..pair_count {
                    if updated[del_start + k].text != updated[add_start + k].text {
                        all_equal = false;
                        break;
                    }
                }
                if all_equal {
                    for k in 0..pair_count {
                        let d = &updated[del_start + k];
                        let a = &updated[add_start + k];
                        let (s, e) = push_str(&mut normalized_text, a.text);
                        normalized_metas.push(DiffLineMeta::new(
                            DiffLineKind::Unchanged,
                            s..e,
                            d.old_lineno,
                            a.new_lineno,
                            None,
                        ));
                    }
                    continue;
                }
            }
            for item in &updated[del_start..add_end] {
                let (s, e) = push_str(&mut normalized_text, item.text);
                normalized_metas.push(DiffLineMeta::new(
                    item.kind,
                    s..e,
                    item.old_lineno,
                    item.new_lineno,
                    None,
                ));
            }
        } else {
            let item = &updated[i];
            let (s, e) = push_str(&mut normalized_text, item.text);
            normalized_metas.push(DiffLineMeta::new(
                item.kind,
                s..e,
                item.old_lineno,
                item.new_lineno,
                None,
            ));
            i += 1;
        }
    }

    process_word_diffs_flat(&normalized_text, &mut normalized_metas);
    DiffHunk::from_flat(
        hunk.old_range.clone(),
        hunk.new_range.clone(),
        Arc::from(normalized_text),
        normalized_metas,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_multibuffer_coordinates() {
        let mut mb = MultiBuffer::new();

        let b1 = Buffer::new(
            "src/main.rs",
            vec![
                "fn main() {".into(),
                "    println!(\"Hello\");".into(),
                "}".into(),
            ],
            1,
            1,
            0,
        );
        let b1_id = mb.add_buffer(b1);

        let b2 = Buffer::new(
            "src/lib.rs",
            vec![
                "pub fn add(a: i32, b: i32) -> i32 {".into(),
                "    a + b".into(),
                "}".into(),
            ],
            1,
            2,
            0,
        );
        let b2_id = mb.add_buffer(b2);

        mb.add_excerpt(Excerpt::new(
            b1_id,
            "src/main.rs",
            FileDiffStatus::Modified,
            0..3,
            None,
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            b2_id,
            "src/lib.rs",
            FileDiffStatus::Added,
            0..3,
            None,
            true,
        ));

        assert_eq!(mb.total_lines(), 6);

        let loc0 = mb.location_for_mb_row(0).expect("row 0 exists");
        assert_eq!(loc0.file_path.as_ref(), "src/main.rs");
        assert_eq!(loc0.buffer_row, 0);

        let loc3 = mb.location_for_mb_row(3).expect("row 3 exists");
        assert_eq!(loc3.file_path.as_ref(), "src/lib.rs");
        assert_eq!(loc3.buffer_row, 0);

        assert_eq!(mb.line_at(1), Some("    println!(\"Hello\");"));
        assert_eq!(mb.line_at(4), Some("    a + b"));
        assert_eq!(mb.mb_row_for_location(1, 1), Some(4));
    }

    #[test]
    fn test_multibuffer_expand_and_collapse() {
        let mut mb = MultiBuffer::new();
        let b = Buffer::new("test.rs", (0..10).map(|i| i.to_string()).collect(), 1, 0, 0);
        let b_id = mb.add_buffer(b);
        mb.add_excerpt(Excerpt::new(
            b_id,
            "test.rs",
            FileDiffStatus::Modified,
            3..7,
            None,
            true,
        ));

        assert_eq!(mb.total_lines(), 4);

        let (up, down) = mb.expand_excerpt(0, 2, 1);
        assert_eq!(up, 2);
        assert_eq!(down, 1);
        assert_eq!(mb.excerpts[0].buffer_range, 1..8);
        assert_eq!(mb.total_lines(), 7);

        mb.toggle_collapse(0);
        assert_eq!(mb.total_lines(), 0);

        mb.toggle_collapse(0);
        assert_eq!(mb.total_lines(), 7);

        mb.expand_excerpt_all(0);
        assert_eq!(mb.excerpts[0].buffer_range, 0..10);
        assert_eq!(mb.total_lines(), 10);
    }

    #[test]
    fn test_merge_adjacent_excerpts() {
        let mut mb = MultiBuffer::new();
        let b = Buffer::new("test.rs", (0..20).map(|i| i.to_string()).collect(), 1, 0, 0);
        let b_id = mb.add_buffer(b);
        mb.add_excerpt(Excerpt::new(
            b_id,
            "test.rs",
            FileDiffStatus::Modified,
            2..5,
            None,
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            b_id,
            "test.rs",
            FileDiffStatus::Modified,
            6..10,
            None,
            false,
        ));

        mb.merge_adjacent_excerpts();
        assert_eq!(mb.excerpts.len(), 1);
        assert_eq!(mb.excerpts[0].buffer_range, 2..10);

        let mut mb2 = MultiBuffer::new();
        let b2 = Buffer::new("diff.rs", (0..20).map(|i| i.to_string()).collect(), 1, 0, 0);
        let b2_id = mb2.add_buffer(b2);
        mb2.add_excerpt(Excerpt::new(
            b2_id,
            "diff.rs",
            FileDiffStatus::Modified,
            6..10,
            None,
            true,
        ));
        mb2.add_excerpt(Excerpt::new(
            b2_id,
            "diff.rs",
            FileDiffStatus::Modified,
            2..7,
            None,
            false,
        ));
        mb2.merge_adjacent_excerpts();
        assert_eq!(mb2.excerpts.len(), 1);
        assert_eq!(mb2.excerpts[0].buffer_range, 2..10);

        let mut mb3 = MultiBuffer::new();
        let b3 = Buffer::new("hunk.rs", vec!["a".into(), "b".into()], 1, 0, 0);
        let b3_id = mb3.add_buffer(b3);
        let hunk = Arc::new(DiffHunk::new(
            1..2,
            1..2,
            vec![DiffLine {
                old_lineno: Some(1),
                new_lineno: Some(1),
                kind: DiffLineKind::Unchanged,
                text: "a".into(),
                word_diff_ranges: None,
            }],
        ));
        mb3.add_excerpt(Excerpt::new(
            b3_id,
            "hunk.rs",
            FileDiffStatus::Modified,
            0..1,
            Some(hunk.clone()),
            true,
        ));
        mb3.add_excerpt(Excerpt::new(
            b3_id,
            "hunk.rs",
            FileDiffStatus::Modified,
            0..1,
            Some(hunk),
            false,
        ));
        mb3.merge_adjacent_excerpts();
        assert_eq!(mb3.excerpts.len(), 2);
    }

    #[test]
    fn test_replace_and_remove_file() {
        let mut mb = MultiBuffer::new();
        let b1 = Buffer::new("a.rs", vec!["a1".into(), "a2".into()], 1, 1, 0);
        let b2 = Buffer::new("b.rs", vec!["b1".into()], 1, 1, 0);
        let b3 = Buffer::new("c.rs", vec!["c1".into()], 1, 1, 0);
        let id1 = mb.add_buffer(b1);
        let id2 = mb.add_buffer(b2);
        let id3 = mb.add_buffer(b3);

        mb.add_excerpt(Excerpt::new(
            id1,
            "a.rs",
            FileDiffStatus::Modified,
            0..2,
            None,
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id2,
            "b.rs",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id3,
            "c.rs",
            FileDiffStatus::Modified,
            0..1,
            None,
            true,
        ));

        let b2_new = Buffer::new("b.rs", vec!["b_new_1".into(), "b_new_2".into()], 1, 2, 1);
        let id2_new = b2_new.id;
        let ex2_new = Excerpt::new(id2_new, "b.rs", FileDiffStatus::Modified, 0..2, None, true);
        mb.replace_file("b.rs", vec![b2_new], vec![ex2_new]);

        assert_eq!(mb.total_lines(), 5);
        assert_eq!(mb.line_at(2), Some("b_new_1"));
        assert_eq!(mb.line_at(3), Some("b_new_2"));
        assert_eq!(mb.line_at(4), Some("c1"));
        assert!(mb.buffer(id2).is_none());

        assert!(mb.remove_file("b.rs"));
        assert!(!mb.remove_file("b.rs"));
        assert_eq!(mb.total_lines(), 3);
        assert_eq!(mb.line_at(2), Some("c1"));
    }

    #[test]
    fn promote_disk_hunk_buffer_edit_updates_hunk_and_ignores_self_save() {
        let dir = std::env::temp_dir().join(format!("aera-mb-promote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("mkdir");
        let file = dir.join("demo.rs");
        std::fs::write(&file, "line1\nline2_new\nline3\nline4\n").expect("write");

        let mut mb = MultiBuffer::new();
        mb.base_directory = Some(dir.clone());

        let hunk = Arc::new(DiffHunk::new(
            1..4,
            1..4,
            vec![
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "line1".into(),
                    old_lineno: Some(1),
                    new_lineno: Some(1),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "line2_old".into(),
                    old_lineno: Some(2),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "line2_new".into(),
                    old_lineno: None,
                    new_lineno: Some(2),
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Unchanged,
                    text: "line3".into(),
                    old_lineno: Some(3),
                    new_lineno: Some(3),
                    word_diff_ranges: None,
                },
            ],
        ));
        let mut buf = Buffer::new_lazy_diff("demo.rs", 1, hunk.line_count(), 1, 1);
        buf.full_disk_path = Some(file.clone());
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "demo.rs",
            FileDiffStatus::Modified,
            0..4,
            Some(hunk),
            true,
        ));

        let edit = mb
            .replace_buffer_range(id, BufferPoint::new(2, 5), BufferPoint::new(2, 5), "!")
            .expect("edit promoted buffer");
        assert_eq!(edit.new_text, "!");
        let promoted = mb.buffer(id).expect("buffer");
        assert!(promoted.is_full_file);
        assert!(promoted.is_dirty);
        assert_eq!(promoted.line_count(), 4);
        assert_eq!(promoted.line(2), Some("line3!"));
        assert_eq!(
            promoted.baseline_lines_vec(),
            vec!["line1", "line2_old", "line3", "line4"]
        );
        assert_eq!(mb.excerpts[0].buffer_range, 0..3);

        let updated_hunk = mb.excerpts[0].hunk.as_ref().expect("hunk");
        assert!(
            updated_hunk
                .lines()
                .any(|l| l.kind == DiffLineKind::Added && l.text == "line3!")
        );

        let (saved, errs) = mb.save_all_dirty_buffers();
        assert!(errs.is_empty());
        assert_eq!(saved, vec!["demo.rs"]);
        assert!(!mb.has_dirty_buffers());
        assert!(mb.should_ignore_self_saved("demo.rs", &file));

        // External write invalidates FileDiskState self-save suppression immediately.
        std::fs::write(&file, "line1\nexternal edit!\n").expect("external write");
        assert!(!mb.should_ignore_self_saved("demo.rs", &file));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expand_excerpt_promotes_lazy_hunk_buffer_and_merges_adjacent_hunks() {
        let dir = std::env::temp_dir().join(format!(
            "aera-mb-lazy-expand-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("multi.rs");
        std::fs::write(&file, "l1\nl2_new\nl3\nl4\nl5_new\nl6\n").expect("write");

        let mut mb = MultiBuffer::new();
        mb.base_directory = Some(dir.clone());
        let h1 = Arc::new(DiffHunk::new(
            2..3,
            2..3,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "l2_old".into(),
                    old_lineno: Some(2),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "l2_new".into(),
                    old_lineno: None,
                    new_lineno: Some(2),
                    word_diff_ranges: None,
                },
            ],
        ));
        let h2 = Arc::new(DiffHunk::new(
            5..6,
            5..6,
            vec![
                DiffLine {
                    kind: DiffLineKind::Deleted,
                    text: "l5_old".into(),
                    old_lineno: Some(5),
                    new_lineno: None,
                    word_diff_ranges: None,
                },
                DiffLine {
                    kind: DiffLineKind::Added,
                    text: "l5_new".into(),
                    old_lineno: None,
                    new_lineno: Some(5),
                    word_diff_ranges: None,
                },
            ],
        ));
        let mut buf = Buffer::new_lazy_diff("multi.rs", 2, 4, 2, 2);
        buf.is_full_file = false;
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "multi.rs",
            FileDiffStatus::Modified,
            0..2,
            Some(h1),
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "multi.rs",
            FileDiffStatus::Modified,
            2..4,
            Some(h2),
            false,
        ));

        let (up, down) = mb.expand_excerpt(0, 1, 1);
        assert_eq!((up, down), (1, 1));
        assert!(mb.buffer(id).expect("buf").is_full_file);
        // Excerpt 0 expanded to 0..3; gap to excerpt 1 (4..5) is 1 line ("l4"), so they merge!
        assert_eq!(mb.excerpts.len(), 1);
        assert_eq!(mb.excerpts[0].buffer_range, 0..5);
        assert_eq!(
            mb.buffer(id).expect("buf").baseline_lines_vec(),
            vec!["l1", "l2_old", "l3", "l4", "l5_old", "l6"]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn editing_clean_unmodified_file_creates_live_diff_hunk_and_undo_restores_clean() {
        let mut mb = MultiBuffer::new();
        let buf = Buffer::from_disk_lines(
            "clean.rs",
            vec!["fn one() {}".into(), "fn two() {}".into()],
            true,
            None,
            None,
        );
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "clean.rs",
            FileDiffStatus::Unmodified,
            0..2,
            None,
            true,
        ));

        let edit = mb
            .replace_buffer_range(id, BufferPoint::new(1, 3), BufferPoint::new(1, 6), "second")
            .expect("edit clean buffer");
        mb.undo_manager.push(EditTransaction::new(vec![edit]));

        let hunk = mb.excerpts[0].hunk.as_ref().expect("live hunk created");
        assert!(
            hunk.lines()
                .any(|l| l.kind == DiffLineKind::Deleted && l.text == "fn two() {}")
        );
        assert!(
            hunk.lines()
                .any(|l| l.kind == DiffLineKind::Added && l.text == "fn second() {}")
        );
        let b = mb.buffer(id).expect("buf");
        assert_eq!(b.total_additions, 1);
        assert_eq!(b.total_deletions, 1);

        assert!(mb.undo().is_some());
        assert!(mb.excerpts[0].hunk.is_none());
        let b_after_undo = mb.buffer(id).expect("buf");
        assert_eq!(b_after_undo.total_additions, 0);
        assert_eq!(b_after_undo.total_deletions, 0);
    }

    #[test]
    fn scale_10000_excerpts_cow_edit_is_fast() {
        let mut mb = MultiBuffer::new();
        for i in 0..10_000 {
            let path = format!("src/mod_{i:05}/file.rs");
            let buf = Buffer::from_text(path.as_str(), "fn demo() {\n    let x = 1;\n}\n");
            let id = mb.add_buffer(buf);
            mb.add_excerpt(Excerpt::new(
                id,
                path,
                FileDiffStatus::Unmodified,
                0..3,
                None,
                true,
            ));
        }
        assert_eq!(mb.buffers.len(), 10_000);
        assert_eq!(mb.excerpts.len(), 10_000);

        let first_id = mb.excerpts[0].buffer_id;
        let _snapshot = mb.clone();
        let t0 = Instant::now();
        let edit = mb
            .replace_buffer_range(
                first_id,
                BufferPoint::new(1, 12),
                BufferPoint::new(1, 13),
                "2",
            )
            .expect("edit first of 10k");
        let elapsed = t0.elapsed();
        assert_eq!(edit.new_text, "2");
        assert!(
            elapsed < Duration::from_millis(50),
            "10k-excerpt CoW edit took {elapsed:?}"
        );
    }

    #[test]
    fn expand_excerpt_clamps_sibling_boundary_and_merges_without_overlap() {
        let mut mb = MultiBuffer::new();
        let buf = Buffer::new(
            "clamp.rs",
            (1..=12).map(|i| format!("line {i}")).collect(),
            1,
            0,
            0,
        );
        let id = mb.add_buffer(buf);
        // Hunk 1 at lines 2..3 (0-based 1..2), Hunk 2 at lines 6..7 (0-based 5..6): gap = 3 lines (3,4,5)
        let h1 = Arc::new(DiffHunk::new(
            2..3,
            2..3,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "line 2".into(),
                old_lineno: None,
                new_lineno: Some(2),
                word_diff_ranges: None,
            }],
        ));
        let h2 = Arc::new(DiffHunk::new(
            6..7,
            6..7,
            vec![DiffLine {
                kind: DiffLineKind::Added,
                text: "line 6".into(),
                old_lineno: None,
                new_lineno: Some(6),
                word_diff_ranges: None,
            }],
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "clamp.rs",
            FileDiffStatus::Modified,
            1..2,
            Some(h1),
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "clamp.rs",
            FileDiffStatus::Modified,
            5..6,
            Some(h2),
            false,
        ));

        // Request expanding down by 5 across a 3-line gap: must clamp to 3 and merge cleanly without overlap.
        let (up, down) = mb.expand_excerpt(0, 0, 5);
        assert_eq!((up, down), (0, 3));
        assert_eq!(mb.excerpts.len(), 1);
        assert_eq!(mb.excerpts[0].buffer_range, 1..6);
        let hunk = mb.excerpts[0].hunk.as_ref().expect("merged hunk");
        let texts: Vec<&str> = hunk.lines().map(|l| l.text).collect();
        assert_eq!(
            texts,
            vec!["line 2", "line 3", "line 4", "line 5", "line 6"]
        );
    }

    #[test]
    fn expand_excerpt_all_collapses_three_hunks_to_full_buffer() {
        let dir = std::env::temp_dir().join(format!(
            "aera-expand-all-3hunks-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let file = dir.join("three.rs");
        let content = (1..=20)
            .map(|i| format!("row {i}"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&file, content).expect("write file");

        let mut mb = MultiBuffer::new();
        mb.base_directory = Some(dir.clone());
        let mk_hunk = |line: usize| {
            Arc::new(DiffHunk::new(
                line..(line + 1),
                line..(line + 1),
                vec![
                    DiffLine {
                        kind: DiffLineKind::Deleted,
                        text: format!("old {line}"),
                        old_lineno: Some(line),
                        new_lineno: None,
                        word_diff_ranges: None,
                    },
                    DiffLine {
                        kind: DiffLineKind::Added,
                        text: format!("row {line}"),
                        old_lineno: None,
                        new_lineno: Some(line),
                        word_diff_ranges: None,
                    },
                ],
            ))
        };
        let mut buf = Buffer::new_lazy_diff("three.rs", 3, 6, 3, 3);
        buf.is_full_file = false;
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "three.rs",
            FileDiffStatus::Modified,
            0..2,
            Some(mk_hunk(3)),
            true,
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "three.rs",
            FileDiffStatus::Modified,
            2..4,
            Some(mk_hunk(9)),
            false,
        ));
        mb.add_excerpt(Excerpt::new(
            id,
            "three.rs",
            FileDiffStatus::Modified,
            4..6,
            Some(mk_hunk(17)),
            false,
        ));

        mb.expand_excerpt_all(1);
        assert_eq!(mb.excerpts.len(), 1);
        assert_eq!(mb.excerpts[0].buffer_range, 0..20);
        let merged = mb.excerpts[0].hunk.as_ref().expect("merged hunk");
        assert_eq!(merged.editable_line_count(), 20);
        assert_eq!(merged.line_count(), 23);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn expand_excerpt_noop_on_unpromoted_buffer_without_disk_backing() {
        let mut mb = MultiBuffer::new();
        let hunk = Arc::new(DiffHunk::new(
            5..6,
            5..6,
            vec![DiffLine {
                kind: DiffLineKind::Unchanged,
                text: "ctx".to_string(),
                old_lineno: Some(5),
                new_lineno: Some(5),
                word_diff_ranges: None,
            }],
        ));
        let buf = Buffer::new_lazy_diff("commit.rs", 1, 1, 0, 0);
        let id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            id,
            "commit.rs",
            FileDiffStatus::Modified,
            0..1,
            Some(hunk),
            true,
        ));
        let v0 = mb.version;
        assert_eq!(mb.expand_excerpt(0, 5, 5), (0, 0));
        assert_eq!(mb.expand_excerpt_all(0), (0, 0));
        assert_eq!(mb.version, v0);
        assert!(!mb.buffer(id).expect("buf").is_full_file);
    }

    #[test]
    fn failed_disk_read_during_promotion_preserves_lazy_hunks_and_fold_gaps() {
        let dir = std::env::temp_dir().join(format!(
            "aera-promote-fail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(1, |d| d.as_nanos())
        ));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let non_utf8_path = dir.join("binary.rs");
        std::fs::write(&non_utf8_path, [0xff_u8, 0xfe_u8, 0x00_u8]).expect("write bytes");

        for rel_path in ["missing.rs", "binary.rs"] {
            let mut mb = MultiBuffer::new();
            mb.base_directory = Some(dir.clone());
            let mut buf = Buffer::new_lazy_diff(rel_path, 1, 2, 0, 0);
            buf.is_full_file = false;
            buf.disk_file_line_count = Some(20);
            let id = mb.add_buffer(buf);

            let mk_hunk = |line: usize| {
                Arc::new(DiffHunk::new(
                    line..(line + 1),
                    line..(line + 1),
                    vec![DiffLine {
                        kind: DiffLineKind::Unchanged,
                        text: format!("line {line}"),
                        old_lineno: Some(line),
                        new_lineno: Some(line),
                        word_diff_ranges: None,
                    }],
                ))
            };

            mb.add_excerpt(Excerpt::new(
                id,
                rel_path,
                FileDiffStatus::Modified,
                0..1,
                Some(mk_hunk(1)),
                false,
            ));
            mb.add_excerpt(Excerpt::new(
                id,
                rel_path,
                FileDiffStatus::Modified,
                1..2,
                Some(mk_hunk(10)),
                false,
            ));

            let v0 = mb.version;
            assert!(!mb.promote_buffer_to_full_file(id));
            assert_eq!(mb.expand_excerpt(0, 5, 5), (0, 0));
            assert_eq!(mb.expand_excerpt_all(0), (0, 0));
            assert_eq!(mb.version, v0);
            assert!(!mb.buffer(id).expect("buf").is_full_file);
            assert_eq!(mb.excerpts[0].buffer_range, 0..1);
            assert_eq!(mb.excerpts[1].buffer_range, 1..2);

            let dm = crate::display::DisplayMap::from_shared(Arc::new(mb));
            let fold_gaps: Vec<_> = dm
                .visible_lines(0..dm.total_display_lines())
                .into_iter()
                .filter_map(|item| match item.line {
                    crate::display::DisplayLine::FoldGap(gap) => Some(gap),
                    _ => None,
                })
                .collect();
            assert!(
                fold_gaps.iter().any(|g| g.excerpt_index == 0
                    && !g.is_top
                    && g.is_bottom
                    && g.hidden_count == 8),
                "expected inter-hunk fold gap to remain intact for {rel_path}: {fold_gaps:?}"
            );
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn excerpt_list_from_vec_and_insert_vec_keep_exact_chunk_capacity() {
        let mk_excerpt = |idx: usize| {
            Excerpt::new(
                BufferId(idx as u64 + 1),
                format!("src/file_{idx}.rs"),
                FileDiffStatus::Modified,
                idx..(idx + 1),
                None,
                false,
            )
        };

        let total = 5_000;
        let items: Vec<Excerpt> = (0..total).map(mk_excerpt).collect();
        let mut list = ExcerptList::from_vec(items);
        assert_eq!(list.len(), total);
        assert_eq!(list.chunk_count(), total.div_ceil(EXCERPT_CHUNK_TARGET));
        for chunk in &list.chunks {
            assert!(
                chunk.capacity() <= EXCERPT_CHUNK_TARGET,
                "ExcerptList::from_vec retained excess capacity: {}",
                chunk.capacity()
            );
        }
        for i in 0..total {
            assert_eq!(list[i].buffer_id, BufferId(i as u64 + 1));
        }

        // Small Vec with oversized capacity should shrink cleanly.
        let mut oversized_small = Vec::with_capacity(4_096);
        oversized_small.push(mk_excerpt(99_999));
        let small = ExcerptList::from_vec(oversized_small);
        assert!(small.chunks[0].capacity() <= EXCERPT_CHUNK_TARGET);

        // Append-at-end insert_vec keeps order and bounded capacity.
        let append: Vec<Excerpt> = (10_000..11_000).map(mk_excerpt).collect();
        list.insert_vec(list.len(), append);
        assert_eq!(list.len(), total + 1_000);
        assert_eq!(list[total].buffer_id, BufferId(10_001));
        assert_eq!(list[total + 999].buffer_id, BufferId(11_000));

        // Mid-chunk insert_vec exceeding EXCERPT_CHUNK_SPLIT_LIMIT splits without retaining bloated capacity.
        let mid: Vec<Excerpt> = (20_000..20_500).map(mk_excerpt).collect();
        list.insert_vec(10, mid);
        assert_eq!(list.len(), total + 1_500);
        assert_eq!(list[9].buffer_id, BufferId(10));
        assert_eq!(list[10].buffer_id, BufferId(20_001));
        assert_eq!(list[509].buffer_id, BufferId(20_500));
        assert_eq!(list[510].buffer_id, BufferId(11));
        for chunk in &list.chunks {
            assert!(
                chunk.capacity() <= EXCERPT_CHUNK_TARGET,
                "ExcerptList::insert_vec retained excess capacity: {}",
                chunk.capacity()
            );
        }
    }

    #[test]
    fn external_save_respects_version_guard_across_inflight_edits() {
        let mut mb = MultiBuffer::new();
        let buf = Buffer::from_disk_text(
            "src/lib.rs",
            "fn one() {}\n".to_string(),
            Some(PathBuf::from("/srv/app/src/lib.rs")),
            None,
        );
        let buf_id = mb.add_buffer(buf);
        mb.add_excerpt(Excerpt::new(
            buf_id,
            "src/lib.rs",
            FileDiffStatus::Unmodified,
            0..1,
            None,
            true,
        ));

        mb.replace_buffer_range(
            buf_id,
            BufferPoint::new(0, 0),
            BufferPoint::new(0, 0),
            "// hi\n",
        );
        let prepared = mb.prepare_external_saves();
        assert_eq!(prepared.len(), 1);
        let snap = &prepared[0];
        assert_eq!(snap.content, "// hi\nfn one() {}\n");

        // User edits again while async upload is in flight -> stale version must NOT clear dirty flag.
        mb.replace_buffer_range(
            buf_id,
            BufferPoint::new(0, 0),
            BufferPoint::new(0, 0),
            "// v2\n",
        );
        assert!(
            mb.mark_buffer_saved_by_id(snap.buffer_id, snap.version)
                .is_none()
        );
        assert!(mb.has_dirty_buffers());

        // Next save at current version clears dirty flag cleanly.
        let prepared2 = mb.prepare_external_saves();
        assert_eq!(prepared2.len(), 1);
        assert_eq!(
            mb.mark_buffer_saved_by_id(prepared2[0].buffer_id, prepared2[0].version)
                .as_deref(),
            Some("src/lib.rs")
        );
        assert!(!mb.has_dirty_buffers());
    }
}
