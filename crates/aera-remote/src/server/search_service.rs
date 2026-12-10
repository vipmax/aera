//! Streaming server-side project text search with glob filtering, word boundaries,
//! regex support, and cooperative cancellation.

use std::borrow::Cow;
use std::collections::HashSet;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, Ordering};

use regex::{Regex, RegexBuilder};

use crate::protocol::rpc::{RemoteError, RemoteErrorCode};
use crate::protocol::stream::{
    RemoteSearchFileHit, RemoteSearchLineRange, RemoteSearchStreamEvent,
};

const BATCH_MAX_FILES: usize = 16;
const BATCH_MAX_BYTES: usize = 256 * 1024;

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

const BINARY_EXTENSIONS_SORTED: &[&str] = &[
    "7z", "a", "avi", "bin", "bmp", "bz2", "car", "class", "dat", "db", "dll", "dmg", "dylib",
    "eot", "exe", "gif", "gz", "icns", "ico", "jar", "jpeg", "jpg", "mkv", "mov", "mp3", "mp4",
    "o", "obj", "otf", "pdf", "pkg", "png", "pyc", "pyo", "rar", "so", "sqlite", "tar", "tiff",
    "ttf", "wav", "webp", "woff", "woff2", "zip",
];

static DEFAULT_IGNORED_DIR_SET: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| DEFAULT_IGNORED_DIRS.iter().copied().collect());

#[derive(Debug, Clone)]
pub struct ServerSearchParams {
    pub root: String,
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub is_regex: bool,
    pub include_pattern: String,
    pub exclude_pattern: String,
    pub context_lines: usize,
    pub max_file_size: u64,
    pub max_matches: usize,
    pub update_paths: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct RemoteSearchService {
    remote_home: String,
}

impl RemoteSearchService {
    #[must_use]
    pub fn new(remote_home: String) -> Self {
        Self { remote_home }
    }

    pub fn resolve_root(&self, raw: &str) -> Result<PathBuf, RemoteError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(RemoteError::new(
                RemoteErrorCode::NotFound,
                "search root must not be empty",
            ));
        }
        if trimmed == "~" {
            return Ok(PathBuf::from(&self.remote_home));
        }
        if let Some(rest) = trimmed.strip_prefix("~/") {
            return Ok(PathBuf::from(&self.remote_home).join(rest));
        }
        Ok(PathBuf::from(trimmed))
    }
}

pub fn run_streaming_search(
    root: &Path,
    params: &ServerSearchParams,
    cancel_flag: &AtomicBool,
    tx: &async_channel::Sender<RemoteSearchStreamEvent>,
) {
    if params.query.trim().is_empty() || !root.exists() {
        let _ = tx.send_blocking(RemoteSearchStreamEvent::Done {
            total_files_matched: 0,
            total_files_searched: 0,
            is_truncated: false,
            regex_error: None,
        });
        return;
    }

    let matcher = match LineMatcher::compile(params) {
        Ok(m) => m,
        Err(err) => {
            let _ = tx.send_blocking(RemoteSearchStreamEvent::Done {
                total_files_matched: 0,
                total_files_searched: 0,
                is_truncated: false,
                regex_error: Some(err),
            });
            return;
        }
    };

    let include_globs = compile_glob_list(&params.include_pattern);
    let exclude_globs = compile_glob_list(&params.exclude_pattern);

    let files = if let Some(ref rels) = params.update_paths {
        rels.iter()
            .filter_map(|rel| {
                let norm = normalize_rel_str(rel);
                if !file_passes_filters(&norm, &include_globs, &exclude_globs) {
                    return None;
                }
                let disk = root.join(norm.as_ref());
                Some((norm.into_owned(), disk))
            })
            .collect()
    } else {
        collect_searchable_files(root, &include_globs, &exclude_globs, cancel_flag)
    };

    if cancel_flag.load(Ordering::Acquire) {
        return;
    }

    let mut total_files_matched = 0usize;
    let mut total_files_searched = 0usize;
    let mut total_match_estimate = 0usize;
    let mut is_truncated = false;

    let mut batch_files: Vec<RemoteSearchFileHit> = Vec::with_capacity(BATCH_MAX_FILES);
    let mut batch_bytes = 0usize;

    for (rel_path, disk_path) in files {
        if cancel_flag.load(Ordering::Acquire) {
            return;
        }
        if total_match_estimate >= params.max_matches {
            is_truncated = true;
            break;
        }
        total_files_searched += 1;

        if let Some(hit) = search_single_file(&disk_path, &rel_path, &matcher, params) {
            total_files_matched += 1;
            total_match_estimate += hit.match_count;
            let hit_bytes = hit.text.len() + hit.rel_path.len();
            batch_bytes += hit_bytes;
            batch_files.push(hit);

            if batch_files.len() >= BATCH_MAX_FILES || batch_bytes >= BATCH_MAX_BYTES {
                let payload = RemoteSearchStreamEvent::Batch {
                    files: std::mem::take(&mut batch_files),
                    files_searched: total_files_searched,
                };
                batch_bytes = 0;
                if tx.send_blocking(payload).is_err() {
                    return;
                }
            }
        }
    }

    if cancel_flag.load(Ordering::Acquire) {
        return;
    }

    if !batch_files.is_empty()
        && tx
            .send_blocking(RemoteSearchStreamEvent::Batch {
                files: batch_files,
                files_searched: total_files_searched,
            })
            .is_err()
    {
        return;
    }

    let _ = tx.send_blocking(RemoteSearchStreamEvent::Done {
        total_files_matched,
        total_files_searched,
        is_truncated,
        regex_error: None,
    });
}

#[inline]
fn is_binary_extension(ext: &str) -> bool {
    const MAX_BINARY_EXT_LEN: usize = 6;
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

enum LineMatcher {
    Regex(Regex),
    CaseSensitiveLiteral(String),
    CaseInsensitiveLiteral { query_lower: String },
}

impl LineMatcher {
    fn compile(params: &ServerSearchParams) -> Result<Self, String> {
        if params.is_regex {
            RegexBuilder::new(&params.query)
                .case_insensitive(!params.case_sensitive)
                .build()
                .map(Self::Regex)
                .map_err(|e| e.to_string())
        } else if params.whole_word {
            let pattern = format!(r"\b{}\b", regex::escape(&params.query));
            RegexBuilder::new(&pattern)
                .case_insensitive(!params.case_sensitive)
                .build()
                .map(Self::Regex)
                .map_err(|e| e.to_string())
        } else if params.case_sensitive {
            Ok(Self::CaseSensitiveLiteral(params.query.clone()))
        } else {
            Ok(Self::CaseInsensitiveLiteral {
                query_lower: params.query.to_lowercase(),
            })
        }
    }

    fn file_may_have_match(&self, text: &str) -> bool {
        match self {
            Self::Regex(_) => true,
            Self::CaseSensitiveLiteral(needle) => text.contains(needle.as_str()),
            Self::CaseInsensitiveLiteral { query_lower } => {
                has_case_insensitive_match(text, query_lower)
            }
        }
    }

    fn line_has_match(&self, text: &str) -> bool {
        match self {
            Self::Regex(re) => re.is_match(text),
            Self::CaseSensitiveLiteral(needle) => text.contains(needle.as_str()),
            Self::CaseInsensitiveLiteral { query_lower } => {
                has_case_insensitive_match(text, query_lower)
            }
        }
    }
}

fn has_case_insensitive_match(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return false;
    }
    if haystack.is_ascii() && needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        return h.len() >= n.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n));
    }
    haystack.to_lowercase().contains(needle_lower)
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

fn collect_searchable_files(
    root: &Path,
    include_globs: &[Regex],
    exclude_globs: &[Regex],
    cancel_flag: &AtomicBool,
) -> Vec<(String, PathBuf)> {
    let ignored_dirs = &*DEFAULT_IGNORED_DIR_SET;
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(dir) = stack.pop() {
        if cancel_flag.load(Ordering::Acquire) {
            return Vec::new();
        }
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

    files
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
    params: &ServerSearchParams,
) -> Option<RemoteSearchFileHit> {
    let meta = fs::metadata(disk_path).ok()?;
    if meta.len() > params.max_file_size {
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

    let ranges = merge_context_ranges(&matched_rows, total_lines, params.context_lines)
        .into_iter()
        .map(|r| RemoteSearchLineRange {
            start_line: r.start,
            end_line: r.end,
        })
        .collect();

    Some(RemoteSearchFileHit {
        rel_path: rel_path.to_string(),
        text,
        ranges,
        match_count: matched_rows.len(),
    })
}
