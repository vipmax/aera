//! Lazy, virtualized project file tree state and async-friendly directory/file loaders.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use aera_multibuffer::{Buffer, Excerpt, FileDiffStatus};
use gpui::{Rgba, rgb};

use crate::theme::Theme;

const MAX_SEARCH_MATCHES: usize = 150;
const MAX_SEARCH_VISITED_DIRS: usize = 5_000;
const MAX_CLEAN_FILE_BYTES: u64 = 10 * 1024 * 1024;
const BINARY_PROBE_BYTES: usize = 4096;

const IGNORED_DIRECTORIES: &[&str] = &[
    ".git",
    ".build",
    ".swiftpm",
    "node_modules",
    "dist",
    "build",
    "target",
    "Pods",
    "Carthage",
    "DerivedData",
    ".svn",
    ".hg",
    ".bzr",
    ".cache",
    ".idea",
    ".vscode",
    ".gemini",
    ".zig-cache",
    "zig-out",
    "zig-cache",
    ".turbo",
    ".next",
    ".nuxt",
    "venv",
    ".venv",
    "env",
    ".env",
    "coverage",
    ".nyc_output",
    "vendor",
];

/// A single node in the project file tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub relative_path: String,
    pub full_path: PathBuf,
    pub is_directory: bool,
}

/// Flattened visible row produced from [`FileTreeState`] for virtualized list rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisibleFileRow {
    pub entry: FileEntry,
    pub level: usize,
    pub is_expanded: bool,
}

/// Result of a background flat project search.
#[derive(Clone, Debug, Default)]
pub struct SearchFilesResult {
    pub matches: Vec<VisibleFileRow>,
    pub newly_loaded_dirs: Vec<(PathBuf, Vec<FileEntry>)>,
}

/// Snapshot needed to execute a flat file search on a background thread.
#[derive(Clone, Debug)]
pub struct FileSearchRequest {
    pub search_gen: u64,
    pub root_dir: PathBuf,
    pub query_lower: String,
    pub cached_dirs: HashMap<PathBuf, Vec<FileEntry>>,
}

/// In-memory lazy file tree state. Disk I/O runs outside this struct on background threads.
#[derive(Debug, Default)]
pub struct FileTreeState {
    root_dir: Option<PathBuf>,
    root_item: Option<FileEntry>,
    expanded_paths: HashSet<PathBuf>,
    folder_children_cache: HashMap<PathBuf, Vec<FileEntry>>,
    loading_dirs: HashSet<PathBuf>,
    visible_rows: Vec<VisibleFileRow>,
    pub selected_file_path: Option<String>,
    search_query: String,
    root_generation: u64,
    search_generation: u64,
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

    pub fn root_name(&self) -> Option<&str> {
        self.root_item.as_ref().map(|item| item.name.as_str())
    }

    pub fn root_generation(&self) -> u64 {
        self.root_generation
    }

    pub fn can_collapse_all(&self) -> bool {
        !self.expanded_paths.is_empty()
    }

    pub fn visible_rows(&self) -> &[VisibleFileRow] {
        &self.visible_rows
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    /// Resets the tree to `dir` purely in memory and returns the root path to load in the background.
    pub fn set_root(&mut self, dir: Option<PathBuf>) -> Option<PathBuf> {
        self.root_generation = self.root_generation.wrapping_add(1);
        self.search_generation = self.search_generation.wrapping_add(1);
        self.folder_children_cache.clear();
        self.expanded_paths.clear();
        self.loading_dirs.clear();
        self.selected_file_path = None;
        self.search_query.clear();
        self.root_dir = dir.filter(|p| p.is_dir());

        let to_load = if let Some(ref root) = self.root_dir {
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| root.to_string_lossy().to_string());
            self.root_item = Some(FileEntry {
                name,
                relative_path: String::new(),
                full_path: root.clone(),
                is_directory: true,
            });
            self.expanded_paths.insert(root.clone());
            self.loading_dirs.insert(root.clone());
            Some(root.clone())
        } else {
            self.root_item = None;
            None
        };
        self.rebuild_visible_rows_from_cache();
        to_load
    }

    /// Clears cached directory listings while preserving expanded paths, returning directories to reload.
    pub fn prepare_reload(&mut self, ensure_root_expanded: bool) -> Vec<PathBuf> {
        self.root_generation = self.root_generation.wrapping_add(1);
        self.folder_children_cache.clear();
        self.loading_dirs.clear();
        if ensure_root_expanded
            && let Some(ref root) = self.root_dir
            && self.expanded_paths.is_empty()
        {
            self.expanded_paths.insert(root.clone());
        }
        let dirs: Vec<PathBuf> = self.expanded_paths.iter().cloned().collect();
        self.loading_dirs.extend(dirs.iter().cloned());
        self.rebuild_visible_rows_from_cache();
        dirs
    }

    /// Toggles expansion of `path`. Returns `Some(path)` when the directory is not yet cached and needs background loading.
    pub fn toggle_expand(&mut self, path: &Path) -> Option<PathBuf> {
        if self.expanded_paths.contains(path) {
            self.expanded_paths.remove(path);
            self.rebuild_visible_rows_from_cache();
            return None;
        }

        self.expanded_paths.insert(path.to_path_buf());
        let needs_load = !self.folder_children_cache.contains_key(path)
            && self.loading_dirs.insert(path.to_path_buf());
        self.rebuild_visible_rows_from_cache();
        needs_load.then(|| path.to_path_buf())
    }

    pub fn collapse_all(&mut self) {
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

    /// Applies directory listings loaded on a background thread.
    pub fn apply_loaded_dirs(&mut self, root_gen: u64, loaded: Vec<(PathBuf, Vec<FileEntry>)>) {
        if root_gen != self.root_generation {
            return;
        }
        for (dir, children) in loaded {
            self.loading_dirs.remove(&dir);
            self.folder_children_cache.insert(dir, children);
        }
        let root_dir = self.root_dir.as_deref();
        let cache = &self.folder_children_cache;
        self.expanded_paths.retain(|p| {
            root_dir.is_none_or(|root| p.as_path() == root)
                || cache.contains_key(p)
                || cache
                    .values()
                    .flatten()
                    .any(|entry| entry.is_directory && entry.full_path == *p)
        });
        if self.search_query.trim().is_empty() {
            self.rebuild_visible_rows_from_cache();
        }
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
            self.visible_rows = search_cached_only(&root, &trimmed, &self.folder_children_cache);
            Some(FileSearchRequest {
                search_gen: self.search_generation,
                root_dir: root,
                query_lower: trimmed,
                cached_dirs: self.folder_children_cache.clone(),
            })
        } else {
            self.visible_rows.clear();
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
        for (dir, children) in result.newly_loaded_dirs {
            self.folder_children_cache.entry(dir).or_insert(children);
        }
        self.visible_rows = result.matches;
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
        self.visible_rows.clear();
        let trimmed = self.search_query.trim().to_ascii_lowercase();
        if !trimmed.is_empty() {
            if let Some(ref root) = self.root_dir {
                self.visible_rows = search_cached_only(root, &trimmed, &self.folder_children_cache);
            }
            return;
        }
        let Some(root_item) = self.root_item.clone() else {
            return;
        };
        self.append_tree_rows_cached(&root_item, 0);
    }

    fn append_tree_rows_cached(&mut self, item: &FileEntry, level: usize) {
        let is_expanded = item.is_directory && self.expanded_paths.contains(&item.full_path);
        self.visible_rows.push(VisibleFileRow {
            entry: item.clone(),
            level,
            is_expanded,
        });
        if is_expanded
            && let Some(children) = self.folder_children_cache.get(&item.full_path).cloned()
        {
            for child in children {
                self.append_tree_rows_cached(&child, level + 1);
            }
        }
    }
}

/// Reads a batch of directories on a background thread.
pub fn load_directories_batch(
    dirs: Vec<PathBuf>,
    root_dir: Option<&Path>,
) -> Vec<(PathBuf, Vec<FileEntry>)> {
    dirs.into_iter()
        .map(|dir| {
            let children = load_directory_children(&dir, root_dir);
            (dir, children)
        })
        .collect()
}

/// Performs a lazy depth-first search over `root_dir`, reusing `cached` folders and reading
/// uncached subdirectories from disk on demand (safe to run on a background thread).
pub fn search_project_files(
    root_dir: &Path,
    query_lower: &str,
    cached: &HashMap<PathBuf, Vec<FileEntry>>,
) -> SearchFilesResult {
    let mut matches = Vec::new();
    let mut newly_loaded_dirs = Vec::new();
    let mut local_cache: HashMap<PathBuf, Vec<FileEntry>> = HashMap::new();
    let mut stack = vec![root_dir.to_path_buf()];
    let mut visited_dirs = 0usize;

    while let Some(dir) = stack.pop() {
        if visited_dirs >= MAX_SEARCH_VISITED_DIRS || matches.len() >= MAX_SEARCH_MATCHES {
            break;
        }
        visited_dirs += 1;

        let children = if let Some(existing) = cached.get(&dir).or_else(|| local_cache.get(&dir)) {
            existing.clone()
        } else {
            let loaded = load_directory_children(&dir, Some(root_dir));
            local_cache.insert(dir.clone(), loaded.clone());
            newly_loaded_dirs.push((dir, loaded.clone()));
            loaded
        };

        let mut subdirs = Vec::new();
        for child in children {
            let name_matches = child.name.to_ascii_lowercase().contains(query_lower);
            let rel_matches = child
                .relative_path
                .to_ascii_lowercase()
                .contains(query_lower);
            if name_matches || rel_matches {
                matches.push(VisibleFileRow {
                    entry: child.clone(),
                    level: 0,
                    is_expanded: false,
                });
                if matches.len() >= MAX_SEARCH_MATCHES {
                    break;
                }
            }
            if child.is_directory {
                subdirs.push(child.full_path);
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

fn search_cached_only(
    root_dir: &Path,
    query_lower: &str,
    cached: &HashMap<PathBuf, Vec<FileEntry>>,
) -> Vec<VisibleFileRow> {
    let mut matches = Vec::new();
    let mut stack = vec![root_dir.to_path_buf()];
    let mut visited_dirs = 0usize;

    while let Some(dir) = stack.pop() {
        if visited_dirs >= MAX_SEARCH_VISITED_DIRS || matches.len() >= MAX_SEARCH_MATCHES {
            break;
        }
        visited_dirs += 1;

        let Some(children) = cached.get(&dir) else {
            continue;
        };
        let mut subdirs = Vec::new();
        for child in children {
            let name_matches = child.name.to_ascii_lowercase().contains(query_lower);
            let rel_matches = child
                .relative_path
                .to_ascii_lowercase()
                .contains(query_lower);
            if name_matches || rel_matches {
                matches.push(VisibleFileRow {
                    entry: child.clone(),
                    level: 0,
                    is_expanded: false,
                });
                if matches.len() >= MAX_SEARCH_MATCHES {
                    break;
                }
            }
            if child.is_directory {
                subdirs.push(child.full_path.clone());
            }
        }
        for sub in subdirs.into_iter().rev() {
            stack.push(sub);
        }
    }

    matches
}

fn load_directory_children(dir: &Path, root_dir: Option<&Path>) -> Vec<FileEntry> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };

    let base_root = root_dir.unwrap_or(dir);
    let mut items = Vec::new();

    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') && name != ".gitignore" && name != ".env" {
            continue;
        }
        let full_path = entry.path();
        let is_directory = match entry.file_type() {
            Ok(ft) if ft.is_symlink() => full_path.is_dir(),
            Ok(ft) => ft.is_dir(),
            Err(_) => full_path.is_dir(),
        };
        if is_directory && is_ignored_directory(&name) {
            continue;
        }

        let relative_path = normalize_relative_path(&full_path, base_root, &name);
        items.push(FileEntry {
            name,
            relative_path,
            full_path,
            is_directory,
        });
    }

    items.sort_by(|a, b| {
        b.is_directory
            .cmp(&a.is_directory)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });

    items
}

fn is_ignored_directory(name: &str) -> bool {
    IGNORED_DIRECTORIES.contains(&name)
}

fn normalize_relative_path(full_path: &Path, base_root: &Path, fallback_name: &str) -> String {
    let raw = full_path
        .strip_prefix(base_root)
        .ok()
        .map(|rel| rel.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_name.to_string());
    raw.replace('\\', "/")
}

/// Computes the path relative to `repo_root` when `full_path` resides inside it,
/// falling back to `tree_relative_path` otherwise.
pub fn repo_relative_path(
    full_path: &Path,
    tree_relative_path: &str,
    repo_root: Option<&Path>,
) -> String {
    if let Some(root) = repo_root {
        if let Ok(rel) = full_path.strip_prefix(root) {
            let s = rel.to_string_lossy().replace('\\', "/");
            if !s.is_empty() {
                return s;
            }
        }
        if let (Ok(canon_file), Ok(canon_root)) = (full_path.canonicalize(), root.canonicalize())
            && let Ok(rel) = canon_file.strip_prefix(&canon_root)
        {
            let s = rel.to_string_lossy().replace('\\', "/");
            if !s.is_empty() {
                return s;
            }
        }
    }
    tree_relative_path.to_string()
}

/// Reads an unmodified file from disk into a `(Buffer, Excerpt)` pair ready for `MultiBuffer`.
pub fn load_clean_file_buffer(full_path: &Path, relative_path: &str) -> Option<(Buffer, Excerpt)> {
    let meta = std::fs::metadata(full_path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CLEAN_FILE_BYTES {
        return None;
    }

    let bytes = std::fs::read(full_path).ok()?;
    let probe_len = bytes.len().min(BINARY_PROBE_BYTES);
    if bytes[..probe_len].contains(&0) {
        return None;
    }

    let text = String::from_utf8(bytes).ok()?;
    let lines: Vec<String> = if text.is_empty() {
        Vec::new()
    } else {
        text.lines().map(String::from).collect()
    };
    let line_count = lines.len();
    let buffer = Buffer::new(relative_path, lines, 1, 0, 0);
    let excerpt = Excerpt::new(
        buffer.id,
        relative_path,
        FileDiffStatus::Unmodified,
        0..line_count,
        None,
        true,
    );
    Some((buffer, excerpt))
}

/// Returns a subtle language/extension-based icon colour for a file row.
pub fn file_icon_color(file_name: &str, theme: &Theme) -> Rgba {
    let lower = file_name.to_ascii_lowercase();
    match lower.as_str() {
        "cargo.toml" | "cargo.lock" => return rgb(0xDEA584),
        "package.json" | "package-lock.json" | "tsconfig.json" => return rgb(0x61AFEF),
        ".gitignore" | ".gitattributes" | ".gitmodules" => return rgb(0xF05032),
        "dockerfile" | "docker-compose.yml" | "docker-compose.yaml" => return rgb(0x389BFF),
        _ => {}
    }

    let ext = lower.rsplit_once('.').map_or("", |(_, e)| e);
    match ext {
        "rs" => rgb(0xDEA584),
        "swift" => rgb(0xFA7343),
        "ts" | "tsx" | "mts" | "cts" | "c" | "h" | "cpp" | "cc" | "hpp" => rgb(0x519ABA),
        "js" | "jsx" | "mjs" | "cjs" | "json" | "jsonc" => rgb(0xEBCB8B),
        "py" => rgb(0x4B8BBE),
        "go" => rgb(0x00ADD8),
        "toml" | "yaml" | "yml" | "ini" => rgb(0xA074C4),
        "md" | "markdown" | "mdx" | "txt" => rgb(0x88C0D0),
        "html" | "htm" | "svg" => rgb(0xE06C75),
        "css" | "scss" | "sass" => rgb(0x61AFEF),
        "sh" | "bash" | "zsh" | "fish" => rgb(0x98C379),
        "sql" | "db" | "sqlite" => rgb(0xD19A66),
        _ => theme.gutter_foreground,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_temp_tree(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("aera-files-test-{}-{}", name, std::process::id()));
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
            .map(|r| r.entry.name.as_str())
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

        let after_expand: Vec<(&str, usize)> = tree
            .visible_rows()
            .iter()
            .map(|r| (r.entry.name.as_str(), r.level))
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
        assert_eq!(rows[0].entry.name, "deep.rs");
        assert_eq!(rows[0].entry.relative_path, "src/nested/deep.rs");
        assert_eq!(rows[0].level, 0);

        assert!(tree.set_search_query("").is_none());
        assert!(
            tree.visible_rows()
                .iter()
                .any(|r| r.entry.name == "Cargo.toml")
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
        assert_eq!(ex.file_status, FileDiffStatus::Unmodified);
        assert_eq!(ex.buffer_range, 0..1);
        assert!(ex.hunk.is_none());

        let bin_path = root.join("binary.dat");
        std::fs::write(&bin_path, [0_u8, 1, 2, 3]).expect("write binary");
        assert!(load_clean_file_buffer(&bin_path, "binary.dat").is_none());

        let _ = std::fs::remove_dir_all(&root);
    }
}
