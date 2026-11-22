use crate::syntax::SyntaxHighlighter;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_BUFFER_ID: AtomicU64 = AtomicU64::new(1);

/// Unique identifier for a file buffer in [`super::MultiBuffer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BufferId(pub u64);

impl BufferId {
    pub fn new() -> Self {
        BufferId(NEXT_BUFFER_ID.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for BufferId {
    fn default() -> Self {
        Self::new()
    }
}

/// A 2D point coordinate in a file buffer (0-indexed row and column).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct BufferPoint {
    pub row: usize,
    pub col: usize,
}

impl BufferPoint {
    pub const ZERO: Self = BufferPoint { row: 0, col: 0 };

    pub fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

/// Abstraction over how lines are stored in a [`Buffer`].
///
/// Currently backed by `Mutable(Vec<String>)`; designed so zero-copy flat byte
/// slices (`Flat` / `DiffFlat`) can be added later without changing callers.
#[derive(Debug, Clone)]
pub enum BufferStorage {
    Mutable(Vec<String>),
}

impl BufferStorage {
    pub fn line_count(&self) -> usize {
        match self {
            Self::Mutable(lines) => lines.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.line_count() == 0
    }

    pub fn line(&self, row: usize) -> Option<&str> {
        match self {
            Self::Mutable(lines) => lines.get(row).map(String::as_str),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Self::Mutable(lines) => lines.join("\n"),
        }
    }
}

/// Text buffer representing a file or diff snapshot.
#[derive(Debug, Clone)]
pub struct Buffer {
    pub id: BufferId,
    pub file_path: String,
    pub language: &'static str,
    storage: BufferStorage,
    pub baseline_lines: Vec<String>,
    pub start_line_number: usize,
    pub total_additions: usize,
    pub total_deletions: usize,
    pub version: u64,
}

impl Buffer {
    pub fn new(
        file_path: impl Into<String>,
        lines: Vec<String>,
        start_line_number: usize,
        additions: usize,
        deletions: usize,
    ) -> Self {
        let file_path = file_path.into();
        let language = Self::detect_language(&file_path);
        let baseline = lines.clone();
        Self {
            id: BufferId::new(),
            file_path,
            language,
            storage: BufferStorage::Mutable(lines),
            baseline_lines: baseline,
            start_line_number: start_line_number.max(1),
            total_additions: additions,
            total_deletions: deletions,
            version: 0,
        }
    }

    pub fn from_text(file_path: impl Into<String>, text: &str) -> Self {
        let lines: Vec<String> = if text.is_empty() {
            Vec::new()
        } else {
            text.lines().map(String::from).collect()
        };
        Self::new(file_path, lines, 1, 0, 0)
    }

    pub fn storage(&self) -> &BufferStorage {
        &self.storage
    }

    pub fn line_count(&self) -> usize {
        self.storage.line_count()
    }

    pub fn is_empty(&self) -> bool {
        self.storage.is_empty()
    }

    pub fn line(&self, row: usize) -> Option<&str> {
        self.storage.line(row)
    }

    pub fn text(&self) -> String {
        self.storage.text()
    }

    pub fn line_len(&self, row: usize) -> usize {
        self.line(row).map_or(0, str::len)
    }

    pub fn detect_language(path: &str) -> &'static str {
        SyntaxHighlighter::detect_language(path)
    }
}
