//! Shared filesystem ignore rules (`.gitignore`, `.git/info/exclude`, and minimal
//! system/editor noise) plus watch-event path classification for both `aera` and `aera-remote`.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// VCS metadata directories that are always ignored regardless of `.gitignore`.
pub const ALWAYS_IGNORED_DIRS: &[&str] = &[".git", ".svn", ".hg", ".bzr"];

/// Minimal default build/dependency directories ignored unless negated in `.gitignore`.
pub const DEFAULT_IGNORED_DIRS: &[&str] = &["target", "node_modules"];

/// Returns `true` for dotfiles hidden by default in file tree listings.
#[must_use]
pub fn is_hidden_dotfile(name: &str) -> bool {
    name.starts_with('.') && name != ".gitignore" && name != ".env"
}

/// Returns `true` for OS/editor scratch files ignored by filesystem watchers.
#[must_use]
pub fn is_ignored_temp_file(path: &Path) -> bool {
    let ext_ignored = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("swp") || ext.eq_ignore_ascii_case("swo"));
    let name_ignored = path
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            name == ".DS_Store" || name.ends_with('~') || name.contains(".aera-tmp-")
        });
    ext_ignored || name_ignored
}

/// Classification of a raw filesystem watch path relative to a project/repository root.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WatchPathKind {
    Ignored,
    GitState,
    WorkspaceFile(String),
}

/// Evaluates `.gitignore`, `.git/info/exclude`, and minimal default ignore rules relative to a root
/// using `ignore::gitignore::Gitignore`.
#[derive(Clone, Debug)]
pub struct IgnoreMatcher {
    root: PathBuf,
    git_root: Option<PathBuf>,
    default_matcher: Gitignore,
    exclude_matcher: Option<Gitignore>,
    dir_matchers: HashMap<PathBuf, Option<Gitignore>>,
}

impl Default for IgnoreMatcher {
    fn default() -> Self {
        Self::for_root(Path::new(""))
    }
}

impl IgnoreMatcher {
    /// Builds an [`IgnoreMatcher`] rooted at `root`, loading `.git/info/exclude` (if present)
    /// and `.gitignore` files from the git root down to `root`.
    #[must_use]
    pub fn for_root(root: &Path) -> Self {
        let mut matcher = Self {
            root: root.to_path_buf(),
            git_root: None,
            default_matcher: build_default_matcher(root),
            exclude_matcher: None,
            dir_matchers: HashMap::new(),
        };
        matcher.reload_root_rules();
        matcher
    }

    /// Reloads `.git/info/exclude` and cached `.gitignore` files.
    pub fn reload(&mut self) {
        let existing_dirs: Vec<PathBuf> = self.dir_matchers.keys().cloned().collect();
        self.git_root = None;
        self.exclude_matcher = None;
        self.dir_matchers.clear();
        self.reload_root_rules();
        for dir in existing_dirs {
            if !self.dir_matchers.contains_key(&dir) {
                self.load_dir_gitignore(&dir);
            }
        }
    }

    /// Preloads `.gitignore` rules along all ancestor directories from `root` down to `dir`.
    pub fn ensure_dir_loaded(&mut self, dir: &Path) {
        let base = self.effective_base_root();
        let Ok(rel) = dir.strip_prefix(&base) else {
            return;
        };
        let mut acc = base;
        for comp in rel.components() {
            if let Component::Normal(seg) = comp {
                acc.push(seg);
                if !self.dir_matchers.contains_key(&acc) {
                    self.load_dir_gitignore(&acc);
                }
            }
        }
    }

    /// Preloads `.gitignore` rules for all directory segments of a `/`-normalized relative path.
    pub fn ensure_rel_path_loaded(&mut self, rel_path: &str) {
        let Some((dir_part, _)) = rel_path.rsplit_once('/') else {
            return;
        };
        let mut acc = self.root.clone();
        for seg in dir_part.split('/') {
            if seg.is_empty() {
                continue;
            }
            acc.push(seg);
            if !self.dir_matchers.contains_key(&acc) {
                self.load_dir_gitignore(&acc);
            }
        }
    }

    /// Returns `true` if a single child entry inside `parent_dir` should be ignored.
    #[must_use]
    pub fn is_entry_ignored(&mut self, parent_dir: &Path, name: &str, is_dir: bool) -> bool {
        if is_dir && ALWAYS_IGNORED_DIRS.contains(&name) {
            return true;
        }
        self.ensure_dir_loaded(parent_dir);
        let entry_path = parent_dir.join(name);
        if let Ok(rel) = entry_path.strip_prefix(&self.root) {
            let rel_str = normalize_rel_path(rel);
            if !rel_str.is_empty() {
                return self.is_rel_path_ignored(&rel_str, is_dir);
            }
        }
        self.eval_path(&entry_path, is_dir)
    }

    /// Evaluates whether a `/`-normalized path relative to `root` is ignored.
    #[must_use]
    pub fn is_rel_path_ignored(&self, rel_path: &str, is_dir: bool) -> bool {
        let trimmed = rel_path.trim_matches('/');
        if trimmed.is_empty() {
            return false;
        }

        // Check ancestor directory segments top-down so `dir/` rules prune everything inside `dir/`.
        let segments: Vec<&str> = trimmed.split('/').collect();
        let mut acc = self.root.clone();
        for seg in segments.iter().take(segments.len().saturating_sub(1)) {
            if ALWAYS_IGNORED_DIRS.contains(seg) {
                return true;
            }
            acc.push(seg);
            if self.eval_path(&acc, true) {
                return true;
            }
        }

        if is_dir
            && segments
                .last()
                .is_some_and(|last| ALWAYS_IGNORED_DIRS.contains(last))
        {
            return true;
        }
        acc.push(segments[segments.len() - 1]);
        self.eval_path(&acc, is_dir)
    }

    fn eval_path(&self, abs_path: &Path, is_dir: bool) -> bool {
        let mut ignored = self.default_matcher.matched(abs_path, is_dir).is_ignore();

        if let Some(ref exclude) = self.exclude_matcher {
            let m = exclude.matched(abs_path, is_dir);
            if !m.is_none() {
                ignored = m.is_ignore();
            }
        }

        let base = self.effective_base_root();
        let mut cur = base.clone();
        if let Some(Some(gi)) = self.dir_matchers.get(&cur) {
            let m = gi.matched(abs_path, is_dir);
            if !m.is_none() {
                ignored = m.is_ignore();
            }
        }

        if let Ok(rel) = abs_path.strip_prefix(&base) {
            let mut comps = rel.components().peekable();
            while let Some(comp) = comps.next() {
                if comps.peek().is_none() {
                    break;
                }
                if let Component::Normal(seg) = comp {
                    cur.push(seg);
                    if let Some(Some(gi)) = self.dir_matchers.get(&cur) {
                        let m = gi.matched(abs_path, is_dir);
                        if !m.is_none() {
                            ignored = m.is_ignore();
                        }
                    }
                }
            }
        }

        ignored
    }

    fn effective_base_root(&self) -> PathBuf {
        self.git_root
            .clone()
            .filter(|gr| self.root.starts_with(gr))
            .unwrap_or_else(|| self.root.clone())
    }

    fn reload_root_rules(&mut self) {
        if let Some(git_dir) = resolve_git_dir_upwards(&self.root) {
            let git_root = git_root_from_git_dir(&git_dir, &self.root);
            let exclude_root = git_root.as_deref().unwrap_or(&self.root);
            let exclude_path = git_dir.join("info/exclude");
            if exclude_path.is_file() {
                let mut builder = GitignoreBuilder::new(exclude_root);
                let _ = builder.add(&exclude_path);
                if let Ok(gi) = builder.build() {
                    self.exclude_matcher = Some(gi);
                }
            }
            self.git_root = git_root;
        }

        let base = self.effective_base_root();
        self.load_dir_gitignore(&base);
        if base != self.root
            && let Ok(rel) = self.root.strip_prefix(&base)
        {
            let rel_owned = rel.to_path_buf();
            let mut cur = base;
            for comp in rel_owned.components() {
                if let Component::Normal(seg) = comp {
                    cur.push(seg);
                    self.load_dir_gitignore(&cur);
                }
            }
        }
    }

    fn load_dir_gitignore(&mut self, dir: &Path) {
        let path = dir.join(".gitignore");
        let built = if path.is_file() {
            let mut builder = GitignoreBuilder::new(dir);
            let _ = builder.add(&path);
            builder.build().ok()
        } else {
            None
        };
        self.dir_matchers.insert(dir.to_path_buf(), built);
    }
}

fn build_default_matcher(root: &Path) -> Gitignore {
    let mut builder = GitignoreBuilder::new(root);
    for dir in DEFAULT_IGNORED_DIRS {
        let _ = builder.add_line(None, &format!("{dir}/"));
    }
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

/// Classifies a filesystem event path into [`WatchPathKind`].
#[must_use]
pub fn classify_watch_path(
    path: &Path,
    canonical_root: &Path,
    repo_root: &Path,
    ignore: &mut IgnoreMatcher,
) -> WatchPathKind {
    if is_ignored_temp_file(path) {
        return WatchPathKind::Ignored;
    }
    if is_git_state_path(path) {
        return WatchPathKind::GitState;
    }
    let Some(rel_str) = relative_repo_path(path, canonical_root, repo_root) else {
        return WatchPathKind::Ignored;
    };
    ignore.ensure_rel_path_loaded(&rel_str);
    if ignore.is_rel_path_ignored(&rel_str, path.is_dir()) {
        WatchPathKind::Ignored
    } else {
        WatchPathKind::WorkspaceFile(rel_str)
    }
}

/// Returns `true` if `path` points to a mutable git state file (`HEAD`, `index`, `packed-refs`, `commondir`, `refs/`).
#[must_use]
pub fn is_git_state_path(path: &Path) -> bool {
    let mut prev_was_git = false;
    let mut after_git = Vec::new();
    for comp in path.components() {
        if let Component::Normal(seg) = comp {
            let s = seg.to_string_lossy();
            if prev_was_git {
                after_git.push(s);
            } else if s == ".git" {
                prev_was_git = true;
            }
        }
    }
    if !prev_was_git || after_git.is_empty() {
        return false;
    }
    matches!(
        after_git.first().map(AsRef::as_ref),
        Some("HEAD" | "index" | "packed-refs" | "commondir" | "refs")
    ) && (after_git[0] == "refs" || after_git.len() == 1)
}

/// Computes the `/`-normalized path relative to `canonical_root` or `repo_root`, rejecting `.git` internals.
#[must_use]
pub fn relative_repo_path(path: &Path, canonical_root: &Path, repo_root: &Path) -> Option<String> {
    let rel_path = path
        .strip_prefix(canonical_root)
        .or_else(|_| path.strip_prefix(repo_root))
        .map(Path::to_path_buf)
        .ok()
        .or_else(|| {
            path.canonicalize()
                .ok()
                .and_then(|c| c.strip_prefix(canonical_root).ok().map(Path::to_path_buf))
        })?;

    let rel_str = normalize_rel_path(&rel_path);
    if rel_str.is_empty() || rel_str.starts_with(".git/") || rel_str == ".git" {
        None
    } else {
        Some(rel_str)
    }
}

/// Normalizes a relative path to forward slashes.
#[must_use]
pub fn normalize_rel_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw.contains('\\') {
        raw.replace('\\', "/")
    } else {
        raw.into_owned()
    }
}

/// Finds the nearest `.git` directory (handling worktree `.git` gitdir files) walking upward from `start`.
#[must_use]
pub fn resolve_git_dir_upwards(start: &Path) -> Option<PathBuf> {
    let mut cur = Some(start);
    while let Some(dir) = cur {
        let candidate = dir.join(".git");
        if candidate.is_dir() {
            return Some(candidate);
        }
        if candidate.is_file()
            && let Ok(content) = fs::read_to_string(&candidate)
            && let Some(rest) = content
                .lines()
                .find_map(|l| l.trim().strip_prefix("gitdir:"))
        {
            let gitdir = PathBuf::from(rest.trim());
            return Some(if gitdir.is_absolute() {
                gitdir
            } else {
                dir.join(gitdir)
            });
        }
        cur = dir.parent();
    }
    None
}

/// Resolves the nearest `.gitignore` / `.git` project root walking upward from `dir`, falling back to `dir`.
#[must_use]
pub fn find_ignore_root(dir: &Path) -> PathBuf {
    let mut cur = Some(dir);
    let mut fallback_gitignore_root = None;
    while let Some(d) = cur {
        if d.join(".git").exists() {
            return d.to_path_buf();
        }
        if fallback_gitignore_root.is_none() && d.join(".gitignore").is_file() {
            fallback_gitignore_root = Some(d.to_path_buf());
        }
        cur = d.parent();
    }
    fallback_gitignore_root.unwrap_or_else(|| dir.to_path_buf())
}

fn git_root_from_git_dir(git_dir: &Path, start: &Path) -> Option<PathBuf> {
    if git_dir.file_name().is_some_and(|n| n == ".git") {
        return git_dir.parent().map(Path::to_path_buf);
    }
    // Linked worktree `.git` file points into `.git/worktrees/<name>`; walk up from `start`.
    let mut cur = Some(start);
    while let Some(dir) = cur {
        if dir.join(".git").exists() {
            return Some(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn gitignore_and_git_info_exclude_and_negation_rules() {
        let dir = TempDir::new().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join(".git/info")).expect("mkdir .git/info");
        fs::create_dir_all(root.join("build/out")).expect("mkdir build");
        fs::create_dir_all(root.join("vendor/pkg")).expect("mkdir vendor");
        fs::create_dir_all(root.join("src/generated")).expect("mkdir src/generated");

        fs::write(
            root.join(".gitignore"),
            "build/\n*.log\n!keep.log\nsrc/generated/\n",
        )
        .expect("write .gitignore");
        fs::write(root.join(".git/info/exclude"), ".bsp/\n*.local\n").expect("write exclude");
        fs::write(root.join("src/.gitignore"), "*.tmp\n!important.tmp\n")
            .expect("write nested .gitignore");

        let mut matcher = IgnoreMatcher::for_root(root);
        matcher.ensure_dir_loaded(&root.join("src"));

        // .gitignore and .git/info/exclude rules work
        assert!(matcher.is_rel_path_ignored("build", true));
        assert!(matcher.is_rel_path_ignored("build/out/app.jar", false));
        assert!(matcher.is_rel_path_ignored("app.log", false));
        assert!(!matcher.is_rel_path_ignored("keep.log", false));
        assert!(matcher.is_rel_path_ignored(".bsp", true));
        assert!(matcher.is_rel_path_ignored("foo.local", false));

        // Nested .gitignore rules + negation
        assert!(matcher.is_rel_path_ignored("src/cache.tmp", false));
        assert!(!matcher.is_rel_path_ignored("src/important.tmp", false));

        // Unlisted directories like committed `vendor/` are NOT ignored
        assert!(!matcher.is_rel_path_ignored("vendor", true));
        assert!(!matcher.is_rel_path_ignored("vendor/pkg/lib.rs", false));

        // Default system directories (`target/`, `node_modules/`, `.git/`) remain ignored
        assert!(matcher.is_rel_path_ignored("target", true));
        assert!(matcher.is_rel_path_ignored("node_modules/pkg", true));
        assert!(matcher.is_rel_path_ignored(".git/objects", true));
    }

    #[test]
    fn gitignore_can_negate_default_target_and_classify_watch_paths() {
        let dir = TempDir::new().expect("tempdir");
        let root = dir.path();
        fs::create_dir_all(root.join(".git/refs/heads")).expect("mkdir refs");
        fs::create_dir_all(root.join("src")).expect("mkdir src");
        fs::create_dir_all(root.join(".bsp")).expect("mkdir .bsp");
        fs::write(root.join(".gitignore"), ".bsp/\n!target/\n").expect("write .gitignore");

        let mut matcher = IgnoreMatcher::for_root(root);
        assert!(!matcher.is_rel_path_ignored("target", true));

        assert_eq!(
            classify_watch_path(&root.join(".git/index"), root, root, &mut matcher),
            WatchPathKind::GitState
        );
        assert_eq!(
            classify_watch_path(&root.join(".git/logs/HEAD"), root, root, &mut matcher),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join(".git/index.lock"), root, root, &mut matcher),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join(".bsp/bloop.json"), root, root, &mut matcher),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join(".DS_Store"), root, root, &mut matcher),
            WatchPathKind::Ignored
        );
        assert_eq!(
            classify_watch_path(&root.join("src/main.rs"), root, root, &mut matcher),
            WatchPathKind::WorkspaceFile("src/main.rs".into())
        );
    }

    #[test]
    fn subdir_ignore_matcher_inherits_ancestor_gitignore_and_exclude() {
        let dir = TempDir::new().expect("tempdir");
        let repo = dir.path();
        let sub = repo.join("apps/web");
        fs::create_dir_all(repo.join(".git/info")).expect("mkdir .git/info");
        fs::create_dir_all(sub.join("dist")).expect("mkdir dist");
        fs::create_dir_all(sub.join("src")).expect("mkdir src");
        fs::write(repo.join(".gitignore"), "apps/web/dist/\n*.log\n").expect("write root ignore");
        fs::write(repo.join(".git/info/exclude"), "apps/web/secret.txt\n").expect("write exclude");

        let mut matcher = IgnoreMatcher::for_root(&sub);
        assert!(matcher.is_entry_ignored(&sub, "dist", true));
        assert!(matcher.is_entry_ignored(&sub, "debug.log", false));
        assert!(matcher.is_entry_ignored(&sub, "secret.txt", false));
        assert!(!matcher.is_entry_ignored(&sub, "src", true));
    }
}
