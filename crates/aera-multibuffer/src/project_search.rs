use crate::display::DisplayMap;
use crate::multibuffer::{Buffer, Excerpt, FileDiffStatus, MultiBuffer};
use crate::search::{SearchMatch, find_case_insensitive_ascii_or_utf8};
use regex::{Regex, RegexBuilder};
use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::ops::{ControlFlow, Range};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

const DEFAULT_IGNORED_DIRS: &[&str] = &[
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
    ".turbo",
    ".next",
    ".nuxt",
    "venv",
    ".venv",
    "env",
    ".env",
    "__pycache__",
    "coverage",
    ".nyc_output",
    "vendor",
];

/// Sorted lowercase binary extensions for zero-allocation stack-lowercased binary search.
const BINARY_EXTENSIONS_SORTED: &[&str] = &[
    "7z", "a", "avi", "bin", "bmp", "bz2", "car", "class", "dat", "db", "dll", "dmg", "dylib",
    "eot", "exe", "gif", "gz", "icns", "ico", "jar", "jpeg", "jpg", "mkv", "mov", "mp3", "mp4",
    "o", "obj", "otf", "pdf", "pkg", "png", "pyc", "pyo", "rar", "so", "sqlite", "tar", "tiff",
    "ttf", "wav", "webp", "woff", "woff2", "zip",
];

static DEFAULT_IGNORED_DIR_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| DEFAULT_IGNORED_DIRS.iter().copied().collect());

#[inline]
fn is_binary_extension(ext: &str) -> bool {
    const MAX_BINARY_EXT_LEN: usize = 6; // "sqlite"
    let bytes = ext.as_bytes();
    if bytes.is_empty() || bytes.len() > MAX_BINARY_EXT_LEN || !ext.is_ascii() {
        return false;
    }
    let mut buf = [0u8; MAX_BINARY_EXT_LEN];
    for (dst, &b) in buf.iter_mut().zip(bytes) {
        *dst = b.to_ascii_lowercase();
    }
    let Ok(lower) = std::str::from_utf8(&buf[..bytes.len()]) else {
        return false;
    };
    BINARY_EXTENSIONS_SORTED.binary_search(&lower).is_ok()
}

#[inline]
fn normalize_rel_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw.contains('\\') {
        raw.replace('\\', "/")
    } else {
        raw.into_owned()
    }
}

#[inline]
fn normalize_rel_str(rel: &str) -> Cow<'_, str> {
    if rel.contains('\\') {
        Cow::Owned(rel.replace('\\', "/"))
    } else {
        Cow::Borrowed(rel)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectSearchQuery {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub is_regex: bool,
    pub include_pattern: String,
    pub exclude_pattern: String,
    pub context_lines: usize,
    pub max_matches: usize,
    pub max_file_size: u64,
}

impl Default for ProjectSearchQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            case_sensitive: false,
            whole_word: false,
            is_regex: false,
            include_pattern: String::new(),
            exclude_pattern: String::new(),
            context_lines: 2,
            max_matches: 10_000,
            max_file_size: 10 * 1024 * 1024,
        }
    }
}

impl ProjectSearchQuery {
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty()
    }
}

#[derive(Debug, Clone)]
pub struct StreamedSearchHit {
    pub rel_path: String,
    pub text: String,
    pub ranges: Vec<Range<usize>>,
}

#[derive(Debug)]
pub struct ProjectSearchOutput {
    pub display_map: Arc<DisplayMap>,
    pub matches: Vec<SearchMatch>,
    pub total_files_matched: usize,
    pub total_files_searched: usize,
    pub is_truncated: bool,
    pub regex_error: Option<String>,
}

enum LineMatcher {
    Regex(Regex),
    CaseSensitiveLiteral(String),
    CaseInsensitiveLiteral {
        query_lower: String,
        query_chars: Vec<char>,
    },
}

impl LineMatcher {
    fn compile(query: &ProjectSearchQuery) -> Result<Self, String> {
        if query.is_regex {
            RegexBuilder::new(&query.query)
                .case_insensitive(!query.case_sensitive)
                .build()
                .map(LineMatcher::Regex)
                .map_err(|e| e.to_string())
        } else if query.whole_word {
            let pattern = format!(r"\b{}\b", regex::escape(&query.query));
            RegexBuilder::new(&pattern)
                .case_insensitive(!query.case_sensitive)
                .build()
                .map(LineMatcher::Regex)
                .map_err(|e| e.to_string())
        } else if query.case_sensitive {
            Ok(LineMatcher::CaseSensitiveLiteral(query.query.clone()))
        } else {
            let query_lower = query.query.to_lowercase();
            // Always pre-collect `query_chars` once per query so non-ASCII lines in searched
            // files never allocate a temporary `Vec<char>` during matching.
            let query_chars = query_lower.chars().collect();
            Ok(LineMatcher::CaseInsensitiveLiteral {
                query_lower,
                query_chars,
            })
        }
    }

    /// Cheap whole-file pre-check for literal matchers to skip non-matching files without
    /// line-by-line splitting. Regexes return `true` so per-line `^`/`$` anchors stay exact.
    fn file_may_have_match(&self, text: &str) -> bool {
        match self {
            LineMatcher::Regex(_) => true,
            LineMatcher::CaseSensitiveLiteral(needle) => text.contains(needle.as_str()),
            LineMatcher::CaseInsensitiveLiteral {
                query_lower,
                query_chars,
            } => aera_text::has_case_insensitive_match(text, query_lower, query_chars),
        }
    }

    fn line_has_match(&self, text: &str) -> bool {
        match self {
            LineMatcher::Regex(re) => re.is_match(text),
            LineMatcher::CaseSensitiveLiteral(needle) => text.contains(needle.as_str()),
            LineMatcher::CaseInsensitiveLiteral {
                query_lower,
                query_chars,
            } => aera_text::has_case_insensitive_match(text, query_lower, query_chars),
        }
    }

    fn find_matches_in_line(&self, text: &str, row: usize, out: &mut Vec<SearchMatch>) {
        match self {
            LineMatcher::Regex(re) => {
                for m in re.find_iter(text) {
                    if m.start() < m.end() {
                        out.push(SearchMatch {
                            row,
                            start_col: m.start(),
                            end_col: m.end(),
                        });
                    }
                }
            }
            LineMatcher::CaseSensitiveLiteral(needle) => {
                if needle.is_empty() {
                    return;
                }
                let mut offset = 0;
                while let Some(pos) = text[offset..].find(needle.as_str()) {
                    let start = offset + pos;
                    let end = start + needle.len();
                    out.push(SearchMatch {
                        row,
                        start_col: start,
                        end_col: end,
                    });
                    offset = end;
                }
            }
            LineMatcher::CaseInsensitiveLiteral {
                query_lower,
                query_chars,
            } => {
                find_case_insensitive_ascii_or_utf8(text, query_lower, query_chars, row, out);
            }
        }
    }
}

fn compile_glob_list(raw: &str) -> Vec<Regex> {
    raw.split([',', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter_map(|glob| {
            let mut pat = String::from("^");
            let has_slash = glob.contains('/');
            if !has_slash {
                pat.push_str("(?:.*/)?");
            }
            for ch in glob.chars() {
                match ch {
                    '*' => pat.push_str(".*"),
                    '?' => pat.push('.'),
                    '.' | '+' | '(' | ')' | '|' | '^' | '$' | '{' | '}' | '[' | ']' | '\\' => {
                        pat.push('\\');
                        pat.push(ch);
                    }
                    _ => pat.push(ch),
                }
            }
            pat.push('$');
            RegexBuilder::new(&pat).case_insensitive(true).build().ok()
        })
        .collect()
}

fn merge_context_ranges(
    matched_rows: &[usize],
    total_lines: usize,
    ctx: usize,
) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::with_capacity(matched_rows.len());
    for &row in matched_rows {
        let start = row.saturating_sub(ctx);
        let end = (row + ctx + 1).min(total_lines);
        if let Some(last) = ranges.last_mut()
            && start <= last.end
        {
            last.end = last.end.max(end);
        } else {
            ranges.push(start..end);
        }
    }
    ranges
}

fn search_single_file(
    disk_path: &Path,
    rel_path: &str,
    matcher: &LineMatcher,
    query: &ProjectSearchQuery,
) -> Option<(Buffer, Vec<Excerpt>, usize)> {
    let meta = fs::metadata(disk_path).ok()?;
    if meta.len() > query.max_file_size {
        return None;
    }
    let bytes = fs::read(disk_path).ok()?;
    let probe = bytes.len().min(4096);
    if bytes[..probe].contains(&0) {
        return None;
    }
    let text = String::from_utf8(bytes).ok()?;
    if text.is_empty() || !matcher.file_may_have_match(&text) {
        return None;
    }

    let mut matched_rows = Vec::new();
    let mut total_lines = 0usize;
    for (row_idx, line) in text.lines().enumerate() {
        total_lines = row_idx + 1;
        if matcher.line_has_match(line) {
            matched_rows.push(row_idx);
        }
    }
    if matched_rows.is_empty() {
        return None;
    }

    let ranges = merge_context_ranges(&matched_rows, total_lines, query.context_lines);
    let buf = Buffer::from_disk_text(rel_path, text, None, None);
    let buf_id = buf.id;
    let excerpts = ranges
        .into_iter()
        .enumerate()
        .map(|(i, range)| {
            Excerpt::new(
                buf_id,
                rel_path,
                FileDiffStatus::Unmodified,
                range,
                None,
                i == 0,
            )
        })
        .collect();
    Some((buf, excerpts, matched_rows.len()))
}

fn collect_display_matches(
    display_map: &DisplayMap,
    matcher: &LineMatcher,
    max_matches: usize,
) -> (Vec<SearchMatch>, bool) {
    let total_display = display_map.total_display_lines();
    if total_display == 0 || max_matches == 0 {
        return (Vec::new(), max_matches == 0 && total_display > 0);
    }
    let mut matches = Vec::new();
    let mut is_truncated = false;
    let _ = display_map.try_for_each_code_line::<()>(0, total_display - 1, |row, text| {
        if matches.len() >= max_matches {
            is_truncated = true;
            return ControlFlow::Break(());
        }
        matcher.find_matches_in_line(text, row, &mut matches);
        ControlFlow::Continue(())
    });
    if matches.len() > max_matches {
        matches.truncate(max_matches);
        is_truncated = true;
    }
    (matches, is_truncated)
}

fn file_passes_filters(rel_path: &str, include_globs: &[Regex], exclude_globs: &[Regex]) -> bool {
    let ignored_dirs = &*DEFAULT_IGNORED_DIR_SET;
    if Path::new(rel_path).components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| ignored_dirs.contains(s))
    }) {
        return false;
    }
    if let Some(ext) = Path::new(rel_path).extension().and_then(|e| e.to_str())
        && is_binary_extension(ext)
    {
        return false;
    }
    if !include_globs.is_empty() && !include_globs.iter().any(|r| r.is_match(rel_path)) {
        return false;
    }
    if exclude_globs.iter().any(|r| r.is_match(rel_path)) {
        return false;
    }
    true
}

fn build_streamed_buffer_and_excerpts(hit: StreamedSearchHit) -> (Buffer, Vec<Excerpt>) {
    let rel_path: Arc<str> = Arc::from(normalize_rel_str(&hit.rel_path).as_ref());
    let buf = Buffer::from_disk_text(Arc::clone(&rel_path), hit.text, None, None);
    let buf_id = buf.id;
    let excerpts = hit
        .ranges
        .into_iter()
        .enumerate()
        .map(|(i, range)| {
            Excerpt::new(
                buf_id,
                Arc::clone(&rel_path),
                FileDiffStatus::Unmodified,
                range,
                None,
                i == 0,
            )
        })
        .collect();
    (buf, excerpts)
}

pub fn append_streamed_search_batch(
    existing: Option<&MultiBuffer>,
    hits: Vec<StreamedSearchHit>,
    query: &ProjectSearchQuery,
    total_files_searched: usize,
    is_truncated: bool,
    regex_error: Option<String>,
) -> ProjectSearchOutput {
    if let Some(err) = regex_error {
        return ProjectSearchOutput {
            display_map: Arc::new(DisplayMap::new(MultiBuffer::new())),
            matches: Vec::new(),
            total_files_matched: 0,
            total_files_searched,
            is_truncated: false,
            regex_error: Some(err),
        };
    }

    let mut mb = existing.cloned().unwrap_or_else(MultiBuffer::new);
    for hit in hits {
        let (buf, excerpts) = build_streamed_buffer_and_excerpts(hit);
        if !excerpts.is_empty() {
            mb.add_buffer(buf);
            for ex in excerpts {
                mb.add_excerpt(ex);
            }
        }
    }

    let total_files_matched = mb.excerpts.iter().filter(|e| e.is_file_start).count();
    let display_map = Arc::new(DisplayMap::new(mb));
    let (matches, matches_truncated) = match LineMatcher::compile(query) {
        Ok(matcher) => collect_display_matches(&display_map, &matcher, query.max_matches),
        Err(err) => {
            return ProjectSearchOutput {
                display_map,
                matches: Vec::new(),
                total_files_matched,
                total_files_searched,
                is_truncated: false,
                regex_error: Some(err),
            };
        }
    };

    ProjectSearchOutput {
        display_map,
        matches,
        total_files_matched,
        total_files_searched,
        is_truncated: is_truncated || matches_truncated,
        regex_error: None,
    }
}

pub fn update_streamed_search_files(
    existing: &MultiBuffer,
    updated_paths: &[String],
    hits: Vec<StreamedSearchHit>,
    query: &ProjectSearchQuery,
    total_files_searched: usize,
    is_truncated: bool,
    regex_error: Option<String>,
) -> ProjectSearchOutput {
    if let Some(err) = regex_error {
        return ProjectSearchOutput {
            display_map: Arc::new(DisplayMap::new(MultiBuffer::new())),
            matches: Vec::new(),
            total_files_matched: 0,
            total_files_searched,
            is_truncated: false,
            regex_error: Some(err),
        };
    }

    let mut mb = existing.clone();
    let mut hit_by_path: std::collections::HashMap<String, StreamedSearchHit> = hits
        .into_iter()
        .map(|h| (normalize_rel_str(&h.rel_path).into_owned(), h))
        .collect();

    for raw_path in updated_paths {
        let norm = normalize_rel_str(raw_path).into_owned();
        if let Some(hit) = hit_by_path.remove(&norm) {
            let (buf, excerpts) = build_streamed_buffer_and_excerpts(hit);
            if excerpts.is_empty() {
                mb.replace_file(&norm, Vec::new(), Vec::new());
            } else {
                mb.replace_file(&norm, vec![buf], excerpts);
            }
        } else {
            mb.replace_file(&norm, Vec::new(), Vec::new());
        }
    }

    for (rel_path, hit) in hit_by_path {
        let (buf, excerpts) = build_streamed_buffer_and_excerpts(hit);
        if !excerpts.is_empty() {
            mb.replace_file(&rel_path, vec![buf], excerpts);
        }
    }

    let total_files_matched = mb.excerpts.iter().filter(|e| e.is_file_start).count();
    let display_map = Arc::new(DisplayMap::new(mb));
    let (matches, matches_truncated) = match LineMatcher::compile(query) {
        Ok(matcher) => collect_display_matches(&display_map, &matcher, query.max_matches),
        Err(err) => {
            return ProjectSearchOutput {
                display_map,
                matches: Vec::new(),
                total_files_matched,
                total_files_searched,
                is_truncated: false,
                regex_error: Some(err),
            };
        }
    };

    ProjectSearchOutput {
        display_map,
        matches,
        total_files_matched,
        total_files_searched,
        is_truncated: is_truncated || matches_truncated,
        regex_error: None,
    }
}

pub fn update_project_search_files(
    root: &Path,
    existing: &MultiBuffer,
    changed_rel_paths: &[String],
    query: &ProjectSearchQuery,
) -> ProjectSearchOutput {
    if query.is_empty() || !root.exists() {
        return ProjectSearchOutput {
            display_map: Arc::new(DisplayMap::new(MultiBuffer::new())),
            matches: Vec::new(),
            total_files_matched: 0,
            total_files_searched: 0,
            is_truncated: false,
            regex_error: None,
        };
    }

    let matcher = match LineMatcher::compile(query) {
        Ok(m) => m,
        Err(err) => {
            return ProjectSearchOutput {
                display_map: Arc::new(DisplayMap::new(MultiBuffer::new())),
                matches: Vec::new(),
                total_files_matched: 0,
                total_files_searched: 0,
                is_truncated: false,
                regex_error: Some(err),
            };
        }
    };

    let include_globs = compile_glob_list(&query.include_pattern);
    let exclude_globs = compile_glob_list(&query.exclude_pattern);

    let mut mb = existing.clone();
    for rel_path in changed_rel_paths {
        let norm = normalize_rel_str(rel_path);
        if !file_passes_filters(&norm, &include_globs, &exclude_globs) {
            mb.replace_file(&norm, Vec::new(), Vec::new());
            continue;
        }
        let disk_path = root.join(norm.as_ref());
        if let Some((buf, excerpts, _)) = search_single_file(&disk_path, &norm, &matcher, query) {
            mb.replace_file(&norm, vec![buf], excerpts);
        } else {
            mb.replace_file(&norm, Vec::new(), Vec::new());
        }
    }

    let total_files_matched = mb.excerpts.iter().filter(|e| e.is_file_start).count();
    let display_map = Arc::new(DisplayMap::new(mb));
    let (matches, is_truncated) =
        collect_display_matches(&display_map, &matcher, query.max_matches);

    ProjectSearchOutput {
        display_map,
        matches,
        total_files_matched,
        total_files_searched: changed_rel_paths.len(),
        is_truncated,
        regex_error: None,
    }
}

pub fn search_project(root: &Path, query: &ProjectSearchQuery) -> ProjectSearchOutput {
    if query.is_empty() || !root.exists() {
        return ProjectSearchOutput {
            display_map: Arc::new(DisplayMap::new(MultiBuffer::new())),
            matches: Vec::new(),
            total_files_matched: 0,
            total_files_searched: 0,
            is_truncated: false,
            regex_error: None,
        };
    }

    let matcher = match LineMatcher::compile(query) {
        Ok(m) => m,
        Err(err) => {
            return ProjectSearchOutput {
                display_map: Arc::new(DisplayMap::new(MultiBuffer::new())),
                matches: Vec::new(),
                total_files_matched: 0,
                total_files_searched: 0,
                is_truncated: false,
                regex_error: Some(err),
            };
        }
    };

    let ignored_dirs = &*DEFAULT_IGNORED_DIR_SET;
    let include_globs = compile_glob_list(&query.include_pattern);
    let exclude_globs = compile_glob_list(&query.exclude_pattern);

    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut subdirs = Vec::new();
        let mut dir_files = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            let name = entry.file_name();
            if ft.is_dir() {
                let ignored = name.to_str().is_some_and(|s| ignored_dirs.contains(s));
                if !ignored {
                    subdirs.push(path);
                }
            } else if ft.is_file() {
                if let Some(ext) = path.extension().and_then(|e| e.to_str())
                    && is_binary_extension(ext)
                {
                    continue;
                }
                let rel = normalize_rel_path(path.strip_prefix(root).unwrap_or(&path));
                if !include_globs.is_empty() && !include_globs.iter().any(|r| r.is_match(&rel)) {
                    continue;
                }
                if exclude_globs.iter().any(|r| r.is_match(&rel)) {
                    continue;
                }
                dir_files.push((rel, path));
            }
        }
        subdirs.sort();
        dir_files.sort_by(|a, b| a.0.cmp(&b.0));
        files.extend(dir_files);
        for sd in subdirs.into_iter().rev() {
            stack.push(sd);
        }
    }

    let mut mb = MultiBuffer::new();
    let mut total_files_matched = 0usize;
    let mut total_files_searched = 0usize;
    let mut total_match_estimate = 0usize;
    let mut is_truncated = false;

    for (rel_path, disk_path) in files {
        if total_match_estimate >= query.max_matches {
            is_truncated = true;
            break;
        }
        total_files_searched += 1;
        if let Some((buf, excerpts, row_hits)) =
            search_single_file(&disk_path, &rel_path, &matcher, query)
        {
            total_files_matched += 1;
            total_match_estimate += row_hits;
            mb.add_buffer(buf);
            for ex in excerpts {
                mb.add_excerpt(ex);
            }
        }
    }

    let display_map = Arc::new(DisplayMap::new(mb));
    let (matches, matches_truncated) =
        collect_display_matches(&display_map, &matcher, query.max_matches);
    is_truncated |= matches_truncated;

    ProjectSearchOutput {
        display_map,
        matches,
        total_files_matched,
        total_files_searched,
        is_truncated,
        regex_error: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn test_project_search_builds_context_excerpts_and_matches() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("test unwrap")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("aera_proj_search_{nanos}"));
        fs::create_dir_all(root.join("src")).expect("test unwrap");
        fs::create_dir_all(root.join("node_modules/pkg")).expect("test unwrap");

        fs::write(
            root.join("src/main.rs"),
            "line 0\nline 1\nfn needle_one() {}\nline 3\nline 4\nline 5\nline 6\nfn needle_two() {}\nline 8\n",
        )
        .expect("test unwrap");
        fs::write(
            root.join("node_modules/pkg/ignored.js"),
            "const needle_ignored = 1;\n",
        )
        .expect("test unwrap");

        let q = ProjectSearchQuery {
            query: "needle".into(),
            context_lines: 1,
            ..Default::default()
        };
        let out = search_project(&root, &q);
        assert_eq!(out.total_files_matched, 1);
        assert_eq!(out.matches.len(), 2);
        assert!(out.regex_error.is_none());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_project_search_whole_word_and_regex_and_globs() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("test unwrap")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("aera_proj_search_glob_{nanos}"));
        fs::create_dir_all(&root).expect("test unwrap");
        fs::write(root.join("a.rs"), "foo foobar foo\n").expect("test unwrap");
        fs::write(root.join("b.txt"), "foo\n").expect("test unwrap");

        let q = ProjectSearchQuery {
            query: "foo".into(),
            whole_word: true,
            include_pattern: "*.rs".into(),
            ..Default::default()
        };
        let out = search_project(&root, &q);
        assert_eq!(out.total_files_matched, 1);
        assert_eq!(out.matches.len(), 2);

        let bad_re = ProjectSearchQuery {
            query: "[unclosed".into(),
            is_regex: true,
            ..Default::default()
        };
        let bad_out = search_project(&root, &bad_re);
        assert!(bad_out.regex_error.is_some());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_update_project_search_files_incremental() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("test unwrap")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("aera_proj_search_inc_{nanos}"));
        fs::create_dir_all(&root).expect("test unwrap");
        fs::write(root.join("a.rs"), "let target = 1;\n").expect("test unwrap");

        let q = ProjectSearchQuery {
            query: "target".into(),
            ..Default::default()
        };
        let initial = search_project(&root, &q);
        assert_eq!(initial.total_files_matched, 1);
        assert_eq!(initial.matches.len(), 1);

        // New file created with 2 matches
        fs::write(root.join("b.rs"), "target one\ntarget two\n").expect("test unwrap");
        let added = update_project_search_files(
            &root,
            &initial.display_map.multi_buffer,
            &["b.rs".to_string()],
            &q,
        );
        assert_eq!(added.total_files_matched, 2);
        assert_eq!(added.matches.len(), 3);

        // Match removed from a.rs
        fs::write(root.join("a.rs"), "let other = 1;\n").expect("test unwrap");
        let removed = update_project_search_files(
            &root,
            &added.display_map.multi_buffer,
            &["a.rs".to_string()],
            &q,
        );
        assert_eq!(removed.total_files_matched, 1);
        assert_eq!(removed.matches.len(), 2);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn test_binary_extensions_sorted_and_case_insensitive_filter() {
        assert!(
            BINARY_EXTENSIONS_SORTED.windows(2).all(|w| w[0] < w[1]),
            "BINARY_EXTENSIONS_SORTED must remain strictly sorted for binary_search"
        );
        assert!(is_binary_extension("png"));
        assert!(is_binary_extension("PNG"));
        assert!(is_binary_extension("Sqlite"));
        assert!(is_binary_extension("7z"));
        assert!(!is_binary_extension("rs"));
        assert!(!is_binary_extension("typescript"));
        assert!(!is_binary_extension(""));
    }

    #[test]
    fn test_project_search_regex_line_anchors_unicode_and_truncation() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("test unwrap")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("aera_proj_search_adv_{nanos}"));
        fs::create_dir_all(&root).expect("test unwrap");
        fs::write(
            root.join("code.rs"),
            "// заголовок\nfn alpha() {}\n// комментарий — Alpha здесь\nfn alpha_two() {}\n",
        )
        .expect("test unwrap");
        fs::write(root.join("miss.rs"), "// нет совпадений\nlet x = 1;\n").expect("test unwrap");

        // Per-line ^ anchor must match line 2 even though it is not at byte 0 of the file.
        let q_re = ProjectSearchQuery {
            query: "^fn alpha".into(),
            is_regex: true,
            ..Default::default()
        };
        let out_re = search_project(&root, &q_re);
        assert_eq!(out_re.total_files_matched, 1);
        assert_eq!(out_re.matches.len(), 2);

        // ASCII case-insensitive literal on Cyrillic lines + max_matches truncation.
        let q_lit = ProjectSearchQuery {
            query: "alpha".into(),
            max_matches: 2,
            ..Default::default()
        };
        let out_lit = search_project(&root, &q_lit);
        assert_eq!(out_lit.total_files_matched, 1);
        assert_eq!(out_lit.matches.len(), 2);
        assert!(out_lit.is_truncated);

        let _ = fs::remove_dir_all(&root);
    }
}
