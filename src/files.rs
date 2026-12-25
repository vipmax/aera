//! Lazy, virtualized project file tree state and async-friendly directory/file loaders.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus};
use aera_remote::fs_filter::{IgnoreMatcher, find_ignore_root, is_hidden_dotfile};

pub(crate) const MAX_SEARCH_MATCHES: usize = 150;
pub(crate) const MAX_SEARCH_VISITED_DIRS: usize = 5_000;
pub(crate) const MAX_CLEAN_FILE_BYTES: u64 = 10 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 4096;

const ARENA_PAGE_SHIFT: usize = 8;
const ARENA_PAGE_SIZE: usize = 1 << ARENA_PAGE_SHIFT;
const ARENA_PAGE_MASK: usize = ARENA_PAGE_SIZE - 1;

/// A single node in the project file tree.
/// Uses `Arc<str>` / `Arc<Path>` so cloning or sharing across threads/snapshots is O(1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub name: Arc<str>,
    pub relative_path: Arc<str>,
    pub full_path: Arc<Path>,
    pub is_directory: bool,
}

/// Compact handle into [`VisibleFilesSnapshot`] stored inside [`VisibleFileRow`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileEntryId(u32);

impl FileEntryId {
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Compact bitflags for [`VisibleFileRow`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FileRowFlags(u8);

impl FileRowFlags {
    const IS_DIRECTORY: u8 = 1 << 0;
    const IS_EXPANDED: u8 = 1 << 1;

    #[inline]
    pub const fn new(is_directory: bool, is_expanded: bool) -> Self {
        let mut bits = 0_u8;
        if is_directory {
            bits |= Self::IS_DIRECTORY;
        }
        if is_expanded {
            bits |= Self::IS_EXPANDED;
        }
        Self(bits)
    }

    #[inline]
    pub const fn is_directory(self) -> bool {
        (self.0 & Self::IS_DIRECTORY) != 0
    }

    #[inline]
    pub const fn is_expanded(self) -> bool {
        (self.0 & Self::IS_EXPANDED) != 0
    }
}

/// Flattened visible row produced from [`FileTreeState`] for virtualized list rendering.
/// Kept at 8 bytes (`u32` handle + `u16` level + `u8` flags + 1B padding) for cache density.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisibleFileRow {
    pub entry: FileEntryId,
    pub level: u16,
    pub flags: FileRowFlags,
}

const _: () = assert!(std::mem::size_of::<VisibleFileRow>() == 8);

impl VisibleFileRow {
    #[inline]
    pub const fn is_directory(self) -> bool {
        self.flags.is_directory()
    }

    #[inline]
    pub const fn is_expanded(self) -> bool {
        self.flags.is_expanded()
    }
}

#[derive(Clone, Debug, Default)]
struct EntryArena {
    full_pages: Vec<Arc<[FileEntry]>>,
    tail: Vec<FileEntry>,
    len: usize,
    pages_arc: Arc<[Arc<[FileEntry]>]>,
    tail_arc: Arc<[FileEntry]>,
    pages_dirty: bool,
    tail_dirty: bool,
}

#[derive(Clone, Debug, Default)]
struct EntryArenaSnapshot {
    pages: Arc<[Arc<[FileEntry]>]>,
    tail: Arc<[FileEntry]>,
}

impl EntryArenaSnapshot {
    #[inline]
    fn get(&self, id: FileEntryId) -> Option<&FileEntry> {
        let idx = id.index();
        let page_idx = idx >> ARENA_PAGE_SHIFT;
        let offset = idx & ARENA_PAGE_MASK;
        match page_idx.cmp(&self.pages.len()) {
            Ordering::Less => self.pages.get(page_idx).and_then(|p| p.get(offset)),
            Ordering::Equal => self.tail.get(offset),
            Ordering::Greater => None,
        }
    }
}

impl EntryArena {
    fn clear(&mut self) {
        self.full_pages.clear();
        self.tail.clear();
        self.len = 0;
        self.pages_arc = Arc::from([]);
        self.tail_arc = Arc::from([]);
        self.pages_dirty = false;
        self.tail_dirty = false;
    }

    fn push(&mut self, entry: FileEntry) -> Option<FileEntryId> {
        let id = u32::try_from(self.len).ok()?;
        if self.tail.capacity() < ARENA_PAGE_SIZE {
            self.tail
                .reserve(ARENA_PAGE_SIZE.saturating_sub(self.tail.capacity()));
        }
        self.tail.push(entry);
        self.len += 1;
        if self.tail.len() == ARENA_PAGE_SIZE {
            let page: Arc<[FileEntry]> = Arc::from(self.tail.as_slice());
            self.tail.clear();
            self.full_pages.push(page);
            self.pages_dirty = true;
        }
        self.tail_dirty = true;
        Some(FileEntryId(id))
    }

    fn extend_slice(&mut self, entries: &[FileEntry]) -> Option<u32> {
        let start_id = u32::try_from(self.len).ok()?;
        for entry in entries {
            let _ = self.push(entry.clone())?;
        }
        Some(start_id)
    }

    fn sync_snapshot(&mut self) {
        if self.pages_dirty {
            self.pages_arc = Arc::from(self.full_pages.as_slice());
            self.pages_dirty = false;
        }
        if self.tail_dirty {
            self.tail_arc = Arc::from(self.tail.as_slice());
            self.tail_dirty = false;
        }
    }

    #[inline]
    fn snapshot(&self) -> EntryArenaSnapshot {
        EntryArenaSnapshot {
            pages: Arc::clone(&self.pages_arc),
            tail: Arc::clone(&self.tail_arc),
        }
    }
}

/// Immutable O(1)-cloneable snapshot of visible rows and their backing [`FileEntry`] arena.
#[derive(Clone, Debug, Default)]
pub struct VisibleFilesSnapshot {
    rows: Arc<[VisibleFileRow]>,
    entries: EntryArenaSnapshot,
}

impl VisibleFilesSnapshot {
    #[inline]
    pub fn rows(&self) -> &[VisibleFileRow] {
        &self.rows
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    #[inline]
    pub fn entry(&self, id: FileEntryId) -> Option<&FileEntry> {
        self.entries.get(id)
    }
}

/// Strategy for resolving a [`FileEntry`]'s repo-relative path without filesystem syscalls.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoPathMode {
    /// `entry.relative_path` is already repo-relative (or no `repo_root` is set).
    TreeRelative,
    /// Tree root lives inside a subdirectory of `repo_root` (prefix normalized with `/`).
    Prefix(Arc<str>),
    /// Fallback when `repo_root` may be nested inside the tree or unrelated.
    StripFromFullPath,
}

/// A single match returned from a background project search.
#[derive(Clone, Debug)]
pub struct SearchMatch {
    pub dir: PathBuf,
    pub child_index: usize,
    pub entry: FileEntry,
}

/// Result of a background flat project search.
#[derive(Clone, Debug, Default)]
pub struct SearchFilesResult {
    pub matches: Vec<SearchMatch>,
    pub newly_loaded_dirs: Vec<(PathBuf, Arc<[FileEntry]>)>,
}

/// Snapshot needed to execute a flat file search on a background thread.
#[derive(Clone, Debug)]
pub struct FileSearchRequest {
    pub search_gen: u64,
    pub root_dir: PathBuf,
    pub query_lower: String,
    pub cached_dirs: Arc<HashMap<PathBuf, Arc<[FileEntry]>>>,
}

/// In-memory lazy file tree state. Disk I/O runs outside this struct on background threads.
#[derive(Debug)]
pub struct FileTreeState {
    root_dir: Option<PathBuf>,
    canonical_root_dir: Option<PathBuf>,
    root_item: Option<FileEntry>,
    root_entry_id: Option<FileEntryId>,
    expanded_paths: HashSet<PathBuf>,
    folder_children_cache: Arc<HashMap<PathBuf, Arc<[FileEntry]>>>,
    dir_arena_offsets: HashMap<PathBuf, u32>,
    entry_arena: EntryArena,
    loading_dirs: HashSet<PathBuf>,
    visible_rows: Arc<[VisibleFileRow]>,
    scratch_rows: Vec<VisibleFileRow>,
    pub selected_file_path: Option<String>,
    search_query: String,
    root_generation: u64,
    reload_generation: u64,
    search_generation: u64,
}

impl Default for FileTreeState {
    fn default() -> Self {
        Self {
            root_dir: None,
            canonical_root_dir: None,
            root_item: None,
            root_entry_id: None,
            expanded_paths: HashSet::new(),
            folder_children_cache: Arc::new(HashMap::new()),
            dir_arena_offsets: HashMap::new(),
            entry_arena: EntryArena::default(),
            loading_dirs: HashSet::new(),
            visible_rows: Arc::from([]),
            scratch_rows: Vec::new(),
            selected_file_path: None,
            search_query: String::new(),
            root_generation: 0,
            reload_generation: 0,
            search_generation: 0,
        }
    }
}

impl FileTreeState {
    #[cfg(test)]
    pub fn new(root_dir: Option<PathBuf>) -> Self {
        let mut state = Self::default();
        state.set_root(root_dir);
        state
    }

    pub fn root_dir(&self) -> Option<&Path> {
        self.root_dir.as_deref()
    }

    /// Returns a cheap O(1) refcounted handle to the root directory path.
    pub fn root_path_arc(&self) -> Option<Arc<Path>> {
        self.root_item
            .as_ref()
            .map(|item| Arc::clone(&item.full_path))
    }

    pub fn root_name_arc(&self) -> Option<Arc<str>> {
        self.root_item.as_ref().map(|item| Arc::clone(&item.name))
    }

    pub fn root_generation(&self) -> u64 {
        self.root_generation
    }

    pub fn reload_generation(&self) -> u64 {
        self.reload_generation
    }

    pub fn can_collapse_all(&self) -> bool {
        !self.expanded_paths.is_empty()
    }

    #[inline]
    pub fn visible_count(&self) -> usize {
        self.visible_rows.len()
    }

    #[cfg(test)]
    pub fn visible_rows(&self) -> &[VisibleFileRow] {
        &self.visible_rows
    }

    /// Returns an O(1)-cloneable snapshot of visible rows and backing entries for rendering.
    pub fn visible_snapshot(&self) -> VisibleFilesSnapshot {
        VisibleFilesSnapshot {
            rows: Arc::clone(&self.visible_rows),
            entries: self.entry_arena.snapshot(),
        }
    }

    #[cfg(test)]
    #[inline]
    pub fn entry(&self, id: FileEntryId) -> Option<&FileEntry> {
        let idx = id.index();
        let page_idx = idx >> ARENA_PAGE_SHIFT;
        let offset = idx & ARENA_PAGE_MASK;
        match page_idx.cmp(&self.entry_arena.full_pages.len()) {
            Ordering::Less => self
                .entry_arena
                .full_pages
                .get(page_idx)
                .and_then(|p| p.get(offset)),
            Ordering::Equal => self.entry_arena.tail.get(offset),
            Ordering::Greater => None,
        }
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    /// Computes how to resolve `entry.relative_path` into a repo-relative path without syscalls.
    pub fn repo_path_mode(
        &self,
        repo_root: Option<&Path>,
        canonical_repo_root: Option<&Path>,
    ) -> RepoPathMode {
        if repo_root.is_none() && canonical_repo_root.is_none() {
            return RepoPathMode::TreeRelative;
        }
        for (tree_p, repo_p) in [
            (self.root_dir.as_deref(), repo_root),
            (self.canonical_root_dir.as_deref(), canonical_repo_root),
        ] {
            if let (Some(tree_p), Some(repo_p)) = (tree_p, repo_p)
                && let Ok(rel) = tree_p.strip_prefix(repo_p)
            {
                let s = rel.to_string_lossy();
                if s.is_empty() {
                    return RepoPathMode::TreeRelative;
                }
                let normalized: Arc<str> = if s.contains('\\') {
                    Arc::from(s.replace('\\', "/"))
                } else {
                    Arc::from(s.as_ref())
                };
                return RepoPathMode::Prefix(normalized);
            }
        }
        RepoPathMode::StripFromFullPath
    }

    /// Resets the tree to a local `dir` purely in memory and returns the root path to load in the background.
    pub fn set_root(&mut self, dir: Option<PathBuf>) -> Option<PathBuf> {
        let valid_dir = dir.filter(|p| p.is_dir());
        let canonical = valid_dir
            .as_deref()
            .and_then(|p| aera_ui::canonicalize_path(p).ok());
        self.set_root_inner(valid_dir, canonical)
    }

    /// Resets the tree to a remote directory path without probing the local filesystem.
    pub fn set_remote_root(&mut self, dir: PathBuf) -> Option<PathBuf> {
        self.set_root_inner(Some(dir), None)
    }

    fn set_root_inner(
        &mut self,
        root_dir: Option<PathBuf>,
        canonical_root_dir: Option<PathBuf>,
    ) -> Option<PathBuf> {
        self.root_generation = self.root_generation.wrapping_add(1);
        self.reload_generation = self.reload_generation.wrapping_add(1);
        self.search_generation = self.search_generation.wrapping_add(1);
        Arc::make_mut(&mut self.folder_children_cache).clear();
        self.dir_arena_offsets.clear();
        self.entry_arena.clear();
        self.expanded_paths.clear();
        self.loading_dirs.clear();
        self.selected_file_path = None;
        self.search_query.clear();
        self.root_dir = root_dir;
        self.canonical_root_dir = canonical_root_dir;

        let to_load = if let Some(ref root) = self.root_dir {
            let name_cow = root
                .file_name()
                .map(|n| n.to_string_lossy())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| root.to_string_lossy());
            let entry = FileEntry {
                name: Arc::from(name_cow.as_ref()),
                relative_path: Arc::from(""),
                full_path: Arc::from(root.as_path()),
                is_directory: true,
            };
            self.root_entry_id = self.entry_arena.push(entry.clone());
            self.root_item = Some(entry);
            self.entry_arena.sync_snapshot();
            self.expanded_paths.insert(root.clone());
            self.loading_dirs.insert(root.clone());
            Some(root.clone())
        } else {
            self.root_item = None;
            self.root_entry_id = None;
            None
        };
        self.rebuild_visible_rows_from_cache();
        to_load
    }

    /// Schedules a non-destructive reload of all expanded directories, keeping existing rows
    /// visible until the background read completes.
    pub fn prepare_reload(&mut self, ensure_root_expanded: bool) -> Vec<PathBuf> {
        self.reload_generation = self.reload_generation.wrapping_add(1);
        if ensure_root_expanded
            && let Some(ref root) = self.root_dir
            && self.expanded_paths.is_empty()
        {
            self.expanded_paths.insert(root.clone());
            self.rebuild_visible_rows_from_cache();
        }
        let dirs: Vec<PathBuf> = self.expanded_paths.iter().cloned().collect();
        self.loading_dirs.clear();
        self.loading_dirs.extend(dirs.iter().cloned());
        dirs
    }

    /// Toggles expansion of `path`. Returns `Some(path)` when the directory is not yet cached and needs background loading.
    pub fn toggle_expand(&mut self, path: &Path) -> Option<PathBuf> {
        if self.expanded_paths.contains(path) {
            self.expanded_paths.remove(path);
            self.rebuild_visible_rows_from_cache();
            return None;
        }

        self.expand_dir(path)
    }

    /// Ensures `path` is expanded. Returns `Some(path)` when it is not yet cached and needs background loading.
    pub fn expand_dir(&mut self, path: &Path) -> Option<PathBuf> {
        let inserted = self.expanded_paths.insert(path.to_path_buf());
        let needs_load = !self.folder_children_cache.contains_key(path)
            && self.loading_dirs.insert(path.to_path_buf());
        if inserted {
            self.rebuild_visible_rows_from_cache();
        }
        needs_load.then(|| path.to_path_buf())
    }

    /// Ensures `dir` and all intermediate ancestors between `root_dir` and `dir` are expanded.
    pub fn expand_ancestors(&mut self, dir: &Path) -> Vec<PathBuf> {
        let mut chain = Vec::new();
        let mut cursor = Some(dir);
        while let Some(path) = cursor {
            chain.push(path.to_path_buf());
            if self.root_dir.as_deref() == Some(path) {
                break;
            }
            cursor = path.parent();
        }
        chain.reverse();
        let mut to_load = Vec::new();
        for path in chain {
            if let Some(p) = self.expand_dir(&path) {
                to_load.push(p);
            }
        }
        to_load
    }

    /// Updates expanded directory paths when `old_prefix` is renamed or moved to `new_prefix`.
    pub fn remap_expanded_prefix(&mut self, old_prefix: &Path, new_prefix: &Path) {
        let remapped: Vec<(PathBuf, PathBuf)> = self
            .expanded_paths
            .iter()
            .filter_map(|p| {
                p.strip_prefix(old_prefix)
                    .ok()
                    .map(|rel| (p.clone(), new_prefix.join(rel)))
            })
            .collect();
        for (old_p, new_p) in remapped {
            self.expanded_paths.remove(&old_p);
            self.expanded_paths.insert(new_p);
        }
    }

    /// Removes `prefix` and any descendant paths from `expanded_paths` (e.g. after trashing a folder).
    pub fn remove_expanded_prefix(&mut self, prefix: &Path) {
        self.expanded_paths.retain(|p| !p.starts_with(prefix));
    }

    pub fn collapse_all(&mut self) {
        if self.expanded_paths.is_empty() {
            return;
        }
        let Some(root) = self.root_dir.clone() else {
            self.expanded_paths.clear();
            self.rebuild_visible_rows_from_cache();
            return;
        };
        if self.expanded_paths.len() > 1 || !self.expanded_paths.contains(&root) {
            self.expanded_paths.clear();
            self.expanded_paths.insert(root);
        } else {
            self.expanded_paths.clear();
        }
        self.rebuild_visible_rows_from_cache();
    }

    /// Rebuilds the entry arena from live cached directories to reclaim dead slots after repeated reloads.
    fn compact_entry_arena(&mut self) {
        self.entry_arena.clear();
        self.dir_arena_offsets.clear();
        if let Some(ref root_item) = self.root_item {
            self.root_entry_id = self.entry_arena.push(root_item.clone());
        } else {
            self.root_entry_id = None;
        }
        for (dir, children) in self.folder_children_cache.iter() {
            if let Some(start_id) = self.entry_arena.extend_slice(children) {
                self.dir_arena_offsets.insert(dir.clone(), start_id);
            }
        }
        self.entry_arena.sync_snapshot();
    }

    /// Applies directory listings loaded on a background thread.
    pub fn apply_loaded_dirs(&mut self, root_gen: u64, loaded: Vec<(PathBuf, Arc<[FileEntry]>)>) {
        if root_gen != self.root_generation {
            return;
        }
        let mut replaced_existing = false;
        {
            let cache = Arc::make_mut(&mut self.folder_children_cache);
            for (dir, children) in loaded {
                self.loading_dirs.remove(&dir);
                if let Some(start_id) = self.entry_arena.extend_slice(&children)
                    && self
                        .dir_arena_offsets
                        .insert(dir.clone(), start_id)
                        .is_some()
                {
                    replaced_existing = true;
                }
                cache.insert(dir, children);
            }
        }
        let mut compacted = false;
        if replaced_existing {
            let live_count = usize::from(self.root_item.is_some())
                + self
                    .folder_children_cache
                    .values()
                    .map(|entries| entries.len())
                    .sum::<usize>();
            if self.entry_arena.len > live_count.saturating_mul(2).max(ARENA_PAGE_SIZE) {
                self.compact_entry_arena();
                compacted = true;
            }
        }
        if !compacted {
            self.entry_arena.sync_snapshot();
        }

        let root_dir = self.root_dir.as_deref();
        let cache = &self.folder_children_cache;
        self.expanded_paths.retain(|p| {
            root_dir.is_none_or(|root| p.as_path() == root)
                || cache.contains_key(p)
                || cache
                    .values()
                    .flat_map(|entries| entries.iter())
                    .any(|entry| entry.is_directory && entry.full_path.as_ref() == p.as_path())
        });
        if compacted || self.search_query.trim().is_empty() {
            self.rebuild_visible_rows_from_cache();
        }
    }

    /// Atomically swaps in reloaded directory listings without blanking the tree while loading.
    /// Returns `true` if the visible tree changed and requires a UI redraw.
    pub fn apply_reloaded_dirs(
        &mut self,
        root_gen: u64,
        reload_gen: u64,
        loaded: Vec<(PathBuf, Arc<[FileEntry]>)>,
    ) -> bool {
        if root_gen != self.root_generation || reload_gen != self.reload_generation {
            return false;
        }
        if loaded.is_empty() {
            self.loading_dirs.clear();
            return false;
        }

        let prev_expanded_len = self.expanded_paths.len();
        let prev_cache_len = self.folder_children_cache.len();
        let mut any_changed = false;
        {
            let cache = Arc::make_mut(&mut self.folder_children_cache);
            for (dir, children) in loaded {
                self.loading_dirs.remove(&dir);
                if cache.get(&dir) != Some(&children) {
                    any_changed = true;
                }
                cache.insert(dir, children);
            }
        }

        let root_dir = self.root_dir.as_deref();
        {
            let cache = &self.folder_children_cache;
            self.expanded_paths.retain(|p| {
                root_dir.is_none_or(|root| p.as_path() == root)
                    || cache
                        .values()
                        .flat_map(|entries| entries.iter())
                        .any(|entry| entry.is_directory && entry.full_path.as_ref() == p.as_path())
            });
        }
        {
            let expanded = &self.expanded_paths;
            let cache = Arc::make_mut(&mut self.folder_children_cache);
            cache.retain(|dir, _| {
                root_dir.is_none_or(|root| dir.as_path() == root) || expanded.contains(dir)
            });
        }

        if !any_changed
            && self.expanded_paths.len() == prev_expanded_len
            && self.folder_children_cache.len() == prev_cache_len
        {
            return false;
        }

        self.compact_entry_arena();
        self.rebuild_visible_rows_from_cache();
        true
    }

    /// Returns a fresh [`FileSearchRequest`] for the current non-empty query without clearing rows.
    pub fn refresh_search_request(&mut self) -> Option<FileSearchRequest> {
        let trimmed = self.search_query.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return None;
        }
        self.search_generation = self.search_generation.wrapping_add(1);
        let root = self.root_dir.clone()?;
        Some(FileSearchRequest {
            search_gen: self.search_generation,
            root_dir: root,
            query_lower: trimmed,
            cached_dirs: Arc::clone(&self.folder_children_cache),
        })
    }

    /// Updates the search query and returns a [`FileSearchRequest`] if a background scan is needed.
    pub fn set_search_query(&mut self, query: &str) -> Option<FileSearchRequest> {
        if self.search_query == query {
            return None;
        }
        self.search_query = query.to_string();
        self.search_generation = self.search_generation.wrapping_add(1);

        let trimmed = self.search_query.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            self.rebuild_visible_rows_from_cache();
            return None;
        }

        // Immediately show any matches already in cache while the background search walks unvisited folders.
        if let Some(root) = self.root_dir.clone() {
            self.rebuild_search_cached_rows(&trimmed);
            Some(FileSearchRequest {
                search_gen: self.search_generation,
                root_dir: root,
                query_lower: trimmed,
                cached_dirs: Arc::clone(&self.folder_children_cache),
            })
        } else {
            self.visible_rows = Arc::from([]);
            None
        }
    }

    /// Applies background search results if they still match the active search and root generations.
    pub fn apply_search_result(
        &mut self,
        root_gen: u64,
        search_gen: u64,
        result: SearchFilesResult,
    ) {
        if root_gen != self.root_generation
            || search_gen != self.search_generation
            || self.search_query.trim().is_empty()
        {
            return;
        }
        {
            let cache = Arc::make_mut(&mut self.folder_children_cache);
            for (dir, children) in result.newly_loaded_dirs {
                if let std::collections::hash_map::Entry::Vacant(vacant) = cache.entry(dir) {
                    if let Some(start_id) = self.entry_arena.extend_slice(&children) {
                        self.dir_arena_offsets
                            .insert(vacant.key().clone(), start_id);
                    }
                    vacant.insert(children);
                }
            }
        }

        self.scratch_rows.clear();
        for m in result.matches {
            let is_dir = m.entry.is_directory;
            let entry_id = self
                .dir_arena_offsets
                .get(&m.dir)
                .and_then(|&start| {
                    let count = self
                        .folder_children_cache
                        .get(&m.dir)
                        .map_or(0, |v| v.len());
                    if m.child_index < count {
                        u32::try_from(m.child_index)
                            .ok()
                            .and_then(|offset| start.checked_add(offset))
                            .map(FileEntryId)
                    } else {
                        None
                    }
                })
                .or_else(|| self.entry_arena.push(m.entry));
            if let Some(entry) = entry_id {
                self.scratch_rows.push(VisibleFileRow {
                    entry,
                    level: 0,
                    flags: FileRowFlags::new(is_dir, false),
                });
            }
        }
        self.entry_arena.sync_snapshot();
        self.visible_rows = Arc::from(self.scratch_rows.as_slice());
    }

    #[cfg(test)]
    pub fn cached_dir_count(&self) -> usize {
        self.folder_children_cache.len()
    }

    #[cfg(test)]
    pub fn is_expanded(&self, path: &Path) -> bool {
        self.expanded_paths.contains(path)
    }

    fn rebuild_visible_rows_from_cache(&mut self) {
        self.scratch_rows.clear();
        let trimmed = self.search_query.trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            if self.root_dir.is_some() {
                self.rebuild_search_cached_rows(&trimmed);
            } else {
                self.visible_rows = Arc::from([]);
            }
            return;
        }
        let (Some(root_item), Some(root_id)) = (self.root_item.as_ref(), self.root_entry_id) else {
            self.visible_rows = Arc::from([]);
            return;
        };
        append_tree_rows_recursive(
            root_item,
            root_id,
            0,
            &self.expanded_paths,
            &self.folder_children_cache,
            &self.dir_arena_offsets,
            &mut self.scratch_rows,
        );
        self.visible_rows = Arc::from(self.scratch_rows.as_slice());
    }

    fn rebuild_search_cached_rows(&mut self, query_lower: &str) {
        self.scratch_rows.clear();
        let Some(root) = self.root_dir.as_deref() else {
            self.visible_rows = Arc::from([]);
            return;
        };
        search_cached_only_into(
            root,
            query_lower,
            &self.folder_children_cache,
            &self.dir_arena_offsets,
            &mut self.scratch_rows,
        );
        self.visible_rows = Arc::from(self.scratch_rows.as_slice());
    }
}

fn append_tree_rows_recursive(
    item: &FileEntry,
    item_id: FileEntryId,
    level: u16,
    expanded_paths: &HashSet<PathBuf>,
    folder_children_cache: &HashMap<PathBuf, Arc<[FileEntry]>>,
    dir_arena_offsets: &HashMap<PathBuf, u32>,
    out_rows: &mut Vec<VisibleFileRow>,
) {
    let is_expanded = item.is_directory && expanded_paths.contains(item.full_path.as_ref());
    out_rows.push(VisibleFileRow {
        entry: item_id,
        level,
        flags: FileRowFlags::new(item.is_directory, is_expanded),
    });
    if is_expanded
        && let Some(children) = folder_children_cache.get(item.full_path.as_ref())
        && let Some(&start_id) = dir_arena_offsets.get(item.full_path.as_ref())
    {
        let next_level = level.saturating_add(1);
        for (idx, child) in children.iter().enumerate() {
            if let Some(child_id) = u32::try_from(idx)
                .ok()
                .and_then(|offset| start_id.checked_add(offset))
                .map(FileEntryId)
            {
                append_tree_rows_recursive(
                    child,
                    child_id,
                    next_level,
                    expanded_paths,
                    folder_children_cache,
                    dir_arena_offsets,
                    out_rows,
                );
            }
        }
    }
}

/// Reads a batch of directories on a background thread.
pub fn load_directories_batch(
    dirs: Vec<PathBuf>,
    root_dir: Option<&Path>,
) -> Vec<(PathBuf, Arc<[FileEntry]>)> {
    let mut ignore_opt = root_dir.map(|r| IgnoreMatcher::for_root(&find_ignore_root(r)));
    dirs.into_iter()
        .map(|dir| {
            let ignore =
                ignore_opt.get_or_insert_with(|| IgnoreMatcher::for_root(&find_ignore_root(&dir)));
            let children = load_directory_children(&dir, root_dir, ignore);
            (dir, children)
        })
        .collect()
}

/// Performs a lazy depth-first search over `root_dir`, reusing `cached` folders and reading
/// uncached subdirectories from disk on demand (safe to run on a background thread).
pub fn search_project_files(
    root_dir: &Path,
    query_lower: &str,
    cached: &HashMap<PathBuf, Arc<[FileEntry]>>,
) -> SearchFilesResult {
    let mut matches = Vec::new();
    let mut newly_loaded_dirs = Vec::new();
    let mut local_cache: HashMap<PathBuf, Arc<[FileEntry]>> = HashMap::new();
    let mut stack = vec![root_dir.to_path_buf()];
    let mut visited_dirs = 0usize;
    let mut ignore = IgnoreMatcher::for_root(&find_ignore_root(root_dir));

    while let Some(dir) = stack.pop() {
        if visited_dirs >= MAX_SEARCH_VISITED_DIRS || matches.len() >= MAX_SEARCH_MATCHES {
            break;
        }
        visited_dirs += 1;

        let children: Arc<[FileEntry]> =
            if let Some(existing) = cached.get(&dir).or_else(|| local_cache.get(&dir)) {
                Arc::clone(existing)
            } else {
                let loaded = load_directory_children(&dir, Some(root_dir), &mut ignore);
                local_cache.insert(dir.clone(), Arc::clone(&loaded));
                newly_loaded_dirs.push((dir.clone(), Arc::clone(&loaded)));
                loaded
            };

        let mut subdirs = Vec::new();
        for (child_index, child) in children.iter().enumerate() {
            if contains_ignore_case(&child.name, query_lower)
                || contains_ignore_case(&child.relative_path, query_lower)
            {
                matches.push(SearchMatch {
                    dir: dir.clone(),
                    child_index,
                    entry: child.clone(),
                });
                if matches.len() >= MAX_SEARCH_MATCHES {
                    break;
                }
            }
            if child.is_directory {
                subdirs.push(child.full_path.to_path_buf());
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }

    SearchFilesResult {
        matches,
        newly_loaded_dirs,
    }
}

fn search_cached_only_into<'a>(
    root_dir: &'a Path,
    query_lower: &str,
    cached: &'a HashMap<PathBuf, Arc<[FileEntry]>>,
    dir_arena_offsets: &HashMap<PathBuf, u32>,
    out_rows: &mut Vec<VisibleFileRow>,
) {
    let mut stack: Vec<&'a Path> = vec![root_dir];
    let mut visited_dirs = 0usize;

    while let Some(dir) = stack.pop() {
        if visited_dirs >= MAX_SEARCH_VISITED_DIRS || out_rows.len() >= MAX_SEARCH_MATCHES {
            break;
        }
        visited_dirs += 1;

        let Some(children) = cached.get(dir) else {
            continue;
        };
        let Some(&start_id) = dir_arena_offsets.get(dir) else {
            continue;
        };
        let mut subdirs: Vec<&'a Path> = Vec::new();
        for (idx, child) in children.iter().enumerate() {
            if (contains_ignore_case(&child.name, query_lower)
                || contains_ignore_case(&child.relative_path, query_lower))
                && let Some(entry_id) = u32::try_from(idx)
                    .ok()
                    .and_then(|offset| start_id.checked_add(offset))
                    .map(FileEntryId)
            {
                out_rows.push(VisibleFileRow {
                    entry: entry_id,
                    level: 0,
                    flags: FileRowFlags::new(child.is_directory, false),
                });
                if out_rows.len() >= MAX_SEARCH_MATCHES {
                    break;
                }
            }
            if child.is_directory {
                subdirs.push(child.full_path.as_ref());
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }
}

fn load_directory_children(
    dir: &Path,
    root_dir: Option<&Path>,
    ignore: &mut IgnoreMatcher,
) -> Arc<[FileEntry]> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Arc::from([]);
    };

    let base_root = root_dir.unwrap_or(dir);
    let mut items = Vec::new();

    for entry in read_dir.flatten() {
        let name_os = entry.file_name();
        let name_cow = name_os.to_string_lossy();
        if is_hidden_dotfile(&name_cow) {
            continue;
        }
        let full_path = entry.path();
        let is_directory = match entry.file_type() {
            Ok(ft) if ft.is_symlink() => full_path.is_dir(),
            Ok(ft) => ft.is_dir(),
            Err(_) => full_path.is_dir(),
        };
        if is_directory && ignore.is_entry_ignored(dir, &name_cow, true) {
            continue;
        }

        let relative_path = normalize_relative_path(&full_path, base_root, &name_cow);
        items.push(FileEntry {
            name: Arc::from(name_cow.as_ref()),
            relative_path: Arc::from(relative_path.as_ref()),
            full_path: Arc::from(full_path.as_path()),
            is_directory,
        });
    }

    items.sort_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| cmp_ignore_case(&a.name, &b.name))
            .then_with(|| a.name.cmp(&b.name))
    });

    Arc::from(items)
}

#[inline]
fn cmp_ignore_case(a: &str, b: &str) -> Ordering {
    let mut a_bytes = a.bytes();
    let mut b_bytes = b.bytes();
    loop {
        match (a_bytes.next(), b_bytes.next()) {
            (Some(ab), Some(bb)) if ab.is_ascii() && bb.is_ascii() => {
                let ord = ab.to_ascii_lowercase().cmp(&bb.to_ascii_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(_), Some(_)) => {
                return a
                    .chars()
                    .flat_map(char::to_lowercase)
                    .cmp(b.chars().flat_map(char::to_lowercase));
            }
        }
    }
}

#[inline]
pub(crate) fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.is_ascii() {
        let needle = needle.as_bytes();
        let hay = haystack.as_bytes();
        if needle.len() > hay.len() {
            return false;
        }
        let first = needle[0].to_ascii_lowercase();
        if needle.len() == 1 {
            return hay.iter().any(|b| b.to_ascii_lowercase() == first);
        }
        return hay.windows(needle.len()).any(|w| {
            w[0].to_ascii_lowercase() == first && w[1..].eq_ignore_ascii_case(&needle[1..])
        });
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn normalize_relative_path<'a>(
    full_path: &Path,
    base_root: &Path,
    fallback_name: &'a str,
) -> Cow<'a, str> {
    if let Ok(rel) = full_path.strip_prefix(base_root) {
        let s = rel.to_string_lossy();
        if !s.is_empty() {
            if s.contains('\\') {
                return Cow::Owned(s.replace('\\', "/"));
            }
            return Cow::Owned(s.into_owned());
        }
    }
    if fallback_name.contains('\\') {
        Cow::Owned(fallback_name.replace('\\', "/"))
    } else {
        Cow::Borrowed(fallback_name)
    }
}

/// Computes the path relative to `repo_root` (or precomputed `canonical_repo_root`) when
/// `full_path` resides inside it, falling back to `tree_relative_path` otherwise.
/// Performs zero filesystem syscalls.
pub fn repo_relative_path<'a>(
    full_path: &Path,
    tree_relative_path: &'a str,
    repo_root: Option<&Path>,
    canonical_repo_root: Option<&Path>,
) -> Cow<'a, str> {
    for root in [repo_root, canonical_repo_root].into_iter().flatten() {
        if let Ok(rel) = full_path.strip_prefix(root) {
            let s = rel.to_string_lossy();
            if !s.is_empty() {
                if s.contains('\\') {
                    return Cow::Owned(s.replace('\\', "/"));
                }
                return Cow::Owned(s.into_owned());
            }
        }
    }
    Cow::Borrowed(tree_relative_path)
}

/// Outcome of attempting to load an unmodified file from disk for display in `MultiBuffer`.
#[derive(Debug)]
pub enum CleanFileLoad {
    /// Text file loaded successfully and ready for `MultiBuffer`.
    Loaded(Box<Buffer>, Excerpt),
    /// Regular file that cannot be opened inside the text editor (binary bytes,
    /// invalid UTF-8, or exceeds [`MAX_CLEAN_FILE_BYTES`]).
    UnsupportedFile,
    /// Missing path, non-regular file (such as a directory), or unreadable file.
    Unavailable,
}

/// Reads an unmodified file from disk into a `(Buffer, Excerpt)` pair, distinguishing
/// unsupported regular files from missing or unreadable paths.
pub fn try_load_clean_file_buffer(full_path: &Path, relative_path: &str) -> CleanFileLoad {
    let Ok(meta) = std::fs::metadata(full_path) else {
        return CleanFileLoad::Unavailable;
    };
    if !meta.is_file() {
        return CleanFileLoad::Unavailable;
    }
    if meta.len() > MAX_CLEAN_FILE_BYTES {
        return CleanFileLoad::UnsupportedFile;
    }

    let Ok(bytes) = std::fs::read(full_path) else {
        return CleanFileLoad::Unavailable;
    };
    let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
    if bytes[..probe_len].contains(&0) {
        return CleanFileLoad::UnsupportedFile;
    }

    let Ok(text) = String::from_utf8(bytes) else {
        return CleanFileLoad::UnsupportedFile;
    };
    let disk_state = aera_multibuffer::FileDiskState::query(full_path);
    let path_arc: std::sync::Arc<str> = std::sync::Arc::from(relative_path);
    let buffer = Buffer::from_disk_text(
        std::sync::Arc::clone(&path_arc),
        text,
        Some(full_path.to_path_buf()),
        disk_state,
    );
    let line_count = buffer.line_count();
    let excerpt = Excerpt::new(
        buffer.id,
        path_arc,
        FileDiffStatus::Unmodified,
        0..line_count,
        None,
        true,
    );
    CleanFileLoad::Loaded(Box::new(buffer), excerpt)
}

/// Reads an unmodified file from disk into a `(Buffer, Excerpt)` pair ready for `MultiBuffer`.
pub fn load_clean_file_buffer(full_path: &Path, relative_path: &str) -> Option<(Buffer, Excerpt)> {
    match try_load_clean_file_buffer(full_path, relative_path) {
        CleanFileLoad::Loaded(buffer, excerpt) => Some((*buffer, excerpt)),
        CleanFileLoad::UnsupportedFile | CleanFileLoad::Unavailable => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_tree(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aera-files-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src/nested")).expect("create nested dirs");
        std::fs::create_dir_all(dir.join("assets")).expect("create assets dir");
        std::fs::create_dir_all(dir.join("target/debug")).expect("create ignored target dir");
        std::fs::create_dir_all(dir.join("node_modules/pkg")).expect("create ignored node_modules");
        std::fs::create_dir_all(dir.join(".git/objects")).expect("create ignored .git");

        std::fs::write(dir.join("Cargo.toml"), "[package]\nname = \"demo\"\n").expect("write");
        std::fs::write(dir.join(".gitignore"), "target/\n").expect("write");
        std::fs::write(dir.join(".env"), "FOO=bar\n").expect("write");
        std::fs::write(dir.join(".secret"), "hidden\n").expect("write");
        std::fs::write(dir.join("src/main.rs"), "fn main() {}\n").expect("write");
        std::fs::write(dir.join("src/app.rs"), "pub struct App;\n").expect("write");
        std::fs::write(dir.join("src/nested/deep.rs"), "pub fn x() {}\n").expect("write");
        std::fs::write(dir.join("assets/logo.svg"), "<svg/>").expect("write");
        dir
    }

    #[test]
    fn lazy_loads_only_expanded_directories_and_filters_ignored_entries() {
        let root = make_temp_tree("lazy");
        let mut tree = FileTreeState::default();
        let initial_dir = tree.set_root(Some(root.clone())).expect("root scheduled");
        // No disk read has happened yet during set_root.
        assert_eq!(tree.cached_dir_count(), 0);
        assert_eq!(tree.visible_rows().len(), 1);

        let batch = load_directories_batch(vec![initial_dir], Some(root.as_path()));
        tree.apply_loaded_dirs(tree.root_generation(), batch);

        // Only root should have been read initially.
        assert_eq!(tree.cached_dir_count(), 1);
        let names: Vec<&str> = tree
            .visible_rows()
            .iter()
            .map(|r| tree.entry(r.entry).expect("entry").name.as_ref())
            .collect();

        // Root + dirs (assets, src) sorted before files (.env, .gitignore, Cargo.toml).
        // Ignored (.git, target, node_modules, .secret) must not appear.
        assert_eq!(
            names,
            vec![
                root.file_name().expect("root name").to_str().expect("utf8"),
                "assets",
                "src",
                ".env",
                ".gitignore",
                "Cargo.toml",
            ]
        );
        assert_eq!(tree.visible_rows()[0].level, 0);
        assert_eq!(tree.visible_rows()[1].level, 1);

        // Expand `src`: schedules `src`, then applying loaded entries caches 2 dirs.
        let src_dir = tree.toggle_expand(&root.join("src")).expect("needs load");
        let src_batch = load_directories_batch(vec![src_dir], Some(root.as_path()));
        tree.apply_loaded_dirs(tree.root_generation(), src_batch);
        assert_eq!(tree.cached_dir_count(), 2);

        // Collapsing and re-expanding `src` hits cache without requesting another load.
        assert!(tree.toggle_expand(&root.join("src")).is_none());
        assert!(tree.toggle_expand(&root.join("src")).is_none());

        let after_expand: Vec<(&str, u16)> = tree
            .visible_rows()
            .iter()
            .map(|r| (tree.entry(r.entry).expect("entry").name.as_ref(), r.level))
            .collect();
        assert!(after_expand.contains(&("nested", 2)));
        assert!(after_expand.contains(&("app.rs", 2)));
        assert!(after_expand.contains(&("main.rs", 2)));
        assert!(!after_expand.iter().any(|(n, _)| *n == "deep.rs"));

        // Collapse all returns to only root expanded.
        tree.collapse_all();
        assert!(tree.is_expanded(&root));
        assert!(!tree.is_expanded(&root.join("src")));

        // Second collapse_all collapses root itself.
        tree.collapse_all();
        assert!(!tree.can_collapse_all());
        assert_eq!(tree.visible_rows().len(), 1);

        // Further collapse_all calls are a no-op and must not re-expand root.
        tree.collapse_all();
        assert!(!tree.can_collapse_all());
        assert_eq!(tree.visible_rows().len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn flat_search_finds_nested_files_lazily() {
        let root = make_temp_tree("search");
        let mut tree = FileTreeState::new(Some(root.clone()));
        let root_batch = load_directories_batch(vec![root.clone()], Some(root.as_path()));
        tree.apply_loaded_dirs(tree.root_generation(), root_batch);

        let req = tree.set_search_query("deep").expect("schedules bg search");
        let result = search_project_files(&req.root_dir, &req.query_lower, &req.cached_dirs);
        tree.apply_search_result(tree.root_generation(), req.search_gen, result);

        let rows = tree.visible_rows();
        assert_eq!(rows.len(), 1);
        let entry = tree.entry(rows[0].entry).expect("entry");
        assert_eq!(entry.name.as_ref(), "deep.rs");
        assert_eq!(entry.relative_path.as_ref(), "src/nested/deep.rs");
        assert_eq!(rows[0].level, 0);

        assert!(tree.set_search_query("").is_none());
        assert!(
            tree.visible_rows()
                .iter()
                .any(|r| tree.entry(r.entry).expect("entry").name.as_ref() == "Cargo.toml")
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn load_clean_file_buffer_reads_text_and_skips_binary() {
        let root = make_temp_tree("clean-buf");
        let (buf, ex) = load_clean_file_buffer(&root.join("src/main.rs"), "src/main.rs")
            .expect("loads text file");
        assert_eq!(buf.line_count(), 1);
        assert_eq!(buf.line(0), Some("fn main() {}"));
        assert!(buf.has_trailing_newline);
        assert!(buf.is_full_file);
        assert_eq!(
            buf.full_disk_path.as_deref(),
            Some(root.join("src/main.rs").as_path())
        );
        assert!(buf.saved_disk_state.is_some());
        assert_eq!(ex.file_status, FileDiffStatus::Unmodified);
        assert_eq!(ex.buffer_range, 0..1);
        assert!(ex.hunk.is_none());

        let bin_path = root.join("binary.dat");
        std::fs::write(&bin_path, [0_u8, 1, 2, 3]).expect("write binary");
        assert!(load_clean_file_buffer(&bin_path, "binary.dat").is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn try_load_clean_file_buffer_classifies_unsupported_and_unavailable() {
        let root = make_temp_tree("try-clean-buf");

        let drawio_path = root.join("diagram.drawio");
        std::fs::write(&drawio_path, "<mxfile><diagram/></mxfile>\n").expect("write drawio");
        assert!(matches!(
            try_load_clean_file_buffer(&drawio_path, "diagram.drawio"),
            CleanFileLoad::Loaded(_, _)
        ));

        let nul_path = root.join("doc.docx");
        std::fs::write(&nul_path, b"PK\x03\x04\x14\x00\x06\x00").expect("write docx");
        assert!(matches!(
            try_load_clean_file_buffer(&nul_path, "doc.docx"),
            CleanFileLoad::UnsupportedFile
        ));

        // PDF with invalid UTF-8 bytes and no NUL byte.
        let pdf_path = root.join("report.pdf");
        std::fs::write(&pdf_path, b"%PDF-1.7\n%\xe2\xe3\xcf\xd3\n%%EOF\n").expect("write pdf");
        assert!(matches!(
            try_load_clean_file_buffer(&pdf_path, "report.pdf"),
            CleanFileLoad::UnsupportedFile
        ));

        // Oversized regular file (> MAX_CLEAN_FILE_BYTES) falls back to UnsupportedFile.
        let big_path = root.join("huge.bin");
        let big_file = std::fs::File::create(&big_path).expect("create big");
        big_file
            .set_len(MAX_CLEAN_FILE_BYTES + 1)
            .expect("extend big");
        assert!(matches!(
            try_load_clean_file_buffer(&big_path, "huge.bin"),
            CleanFileLoad::UnsupportedFile
        ));

        assert!(matches!(
            try_load_clean_file_buffer(&root.join("missing.pdf"), "missing.pdf"),
            CleanFileLoad::Unavailable
        ));
        assert!(matches!(
            try_load_clean_file_buffer(&root.join("src"), "src"),
            CleanFileLoad::Unavailable
        ));

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn compact_row_size_and_arena_pagination() {
        assert_eq!(std::mem::size_of::<VisibleFileRow>(), 8);

        let mut arena = EntryArena::default();
        for i in 0..300 {
            let name = Arc::from(format!("file_{i}.rs"));
            let id = arena
                .push(FileEntry {
                    name,
                    relative_path: Arc::from("rel"),
                    full_path: Arc::from(Path::new("/tmp/rel")),
                    is_directory: false,
                })
                .expect("push within u32");
            assert_eq!(id.index(), i);
        }
        arena.sync_snapshot();
        let snap = arena.snapshot();
        assert_eq!(
            snap.get(FileEntryId(0)).expect("0").name.as_ref(),
            "file_0.rs"
        );
        assert_eq!(
            snap.get(FileEntryId(255)).expect("255").name.as_ref(),
            "file_255.rs"
        );
        assert_eq!(
            snap.get(FileEntryId(256)).expect("256").name.as_ref(),
            "file_256.rs"
        );
        assert_eq!(
            snap.get(FileEntryId(299)).expect("299").name.as_ref(),
            "file_299.rs"
        );
        assert!(snap.get(FileEntryId(300)).is_none());
    }

    #[test]
    fn case_insensitive_sort_matches_lowercase_order_and_handles_unicode() {
        let mut names = vec![
            "z.rs", "App.rs", "app.rs", "B.rs", "Ä.rs", "a.rs", "ß.rs", "SS.rs",
        ];
        names.sort_by(|a, b| cmp_ignore_case(a, b).then_with(|| a.cmp(b)));

        let mut expected = vec![
            "z.rs", "App.rs", "app.rs", "B.rs", "Ä.rs", "a.rs", "ß.rs", "SS.rs",
        ];
        expected.sort_by(|a, b| {
            a.to_lowercase()
                .cmp(&b.to_lowercase())
                .then_with(|| a.cmp(b))
        });

        assert_eq!(names, expected);
    }

    #[test]
    fn contains_ignore_case_handles_mixed_case_ascii_and_unicode() {
        assert!(contains_ignore_case("src/Main.rs", "M"));
        assert!(contains_ignore_case("src/Main.rs", "Main"));
        assert!(contains_ignore_case("src/Main.rs", "main.RS"));
        assert!(!contains_ignore_case("src/Main.rs", "Foo"));
        assert!(contains_ignore_case("ÜberFile.rs", "über"));
        assert!(contains_ignore_case("überfile.rs", "ÜBER"));
        assert!(contains_ignore_case("anything", ""));
    }

    #[test]
    fn repeated_dir_reloads_compact_entry_arena() {
        let root = make_temp_tree("arena-compact");
        let mut tree = FileTreeState::new(Some(root.clone()));
        let root_gen = tree.root_generation();

        // Reload root repeatedly; arena must compact instead of growing unbounded.
        for _ in 0..80 {
            let batch = load_directories_batch(vec![root.clone()], Some(root.as_path()));
            tree.apply_loaded_dirs(root_gen, batch);
        }

        assert!(tree.entry_arena.len <= ARENA_PAGE_SIZE);
        let snap = tree.visible_snapshot();
        assert!(!snap.is_empty());
        for row in snap.rows() {
            assert!(snap.entry(row.entry).is_some());
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn repo_path_resolution_avoids_syscalls_with_cached_canonical_root() {
        let root = make_temp_tree("repo-prefix");
        let canon = aera_ui::canonicalize_path(&root).expect("canonicalize root");

        // Subdir tree inside repo root, even with non-canonical vs canonical mismatch.
        let sub = root.join("src");
        let mut tree = FileTreeState::new(Some(sub));
        assert_eq!(
            tree.repo_path_mode(Some(&canon), Some(&canon)),
            RepoPathMode::Prefix(Arc::from("src"))
        );
        assert_eq!(
            tree.repo_path_mode(Some(&root), Some(&canon)),
            RepoPathMode::Prefix(Arc::from("src"))
        );

        // Same root -> TreeRelative (zero allocs).
        tree.set_root(Some(root.clone()));
        assert_eq!(
            tree.repo_path_mode(Some(&canon), Some(&canon)),
            RepoPathMode::TreeRelative
        );

        // Direct repo_relative_path fallback uses precomputed canonical_repo_root.
        let canon_file = canon.join("src/main.rs");
        assert_eq!(
            repo_relative_path(&canon_file, "fallback", Some(&root), Some(&canon)).as_ref(),
            "src/main.rs"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_reload_keeps_visible_rows_until_apply_reloaded_dirs() {
        let root = make_temp_tree("non-destructive-reload");
        let mut tree = FileTreeState::new(Some(root.clone()));
        let root_gen = tree.root_generation();

        let initial_batch = load_directories_batch(vec![root.clone()], Some(root.as_path()));
        tree.apply_loaded_dirs(root_gen, initial_batch);
        let src_dir = tree.toggle_expand(&root.join("src")).expect("expand src");
        let src_batch = load_directories_batch(vec![src_dir.clone()], Some(root.as_path()));
        tree.apply_loaded_dirs(root_gen, src_batch);

        let before_rows = tree.visible_rows().len();
        assert!(before_rows > 2);

        // prepare_reload must NOT clear visible_rows or bump root_generation.
        let dirs = tree.prepare_reload(false);
        assert_eq!(tree.root_generation(), root_gen);
        assert_eq!(tree.visible_rows().len(), before_rows);
        assert_eq!(dirs.len(), 2);

        // Failed / empty RPC result must preserve the existing tree.
        let reload_gen = tree.reload_generation();
        assert!(!tree.apply_reloaded_dirs(root_gen, reload_gen, Vec::new()));
        assert_eq!(tree.visible_rows().len(), before_rows);

        // Unchanged listings return false (no redundant UI redraw).
        let dirs = tree.prepare_reload(false);
        let reload_gen = tree.reload_generation();
        let unchanged = load_directories_batch(dirs, Some(root.as_path()));
        assert!(!tree.apply_reloaded_dirs(root_gen, reload_gen, unchanged));
        assert_eq!(tree.visible_rows().len(), before_rows);

        // Adding a file and deleting an expanded directory updates atomically.
        std::fs::write(root.join("new_file.rs"), "pub fn y() {}\n").expect("write new_file");
        std::fs::remove_dir_all(&src_dir).expect("remove src");

        let dirs = tree.prepare_reload(false);
        let reload_gen = tree.reload_generation();
        let updated = load_directories_batch(dirs, Some(root.as_path()));
        assert!(tree.apply_reloaded_dirs(root_gen, reload_gen, updated));
        assert!(!tree.is_expanded(&src_dir));

        let names: Vec<&str> = tree
            .visible_rows()
            .iter()
            .map(|r| tree.entry(r.entry).expect("entry").name.as_ref())
            .collect();
        assert!(names.contains(&"new_file.rs"));
        assert!(!names.contains(&"src"));

        let _ = std::fs::remove_dir_all(&root);
    }
}
