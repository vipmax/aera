pub mod buffer;
pub mod coordinate;
pub mod excerpt;

pub use buffer::{Buffer, BufferId, BufferPoint, BufferStorage};
pub use coordinate::{ExcerptLocation, MultiBufferPoint, MultiBufferRow};
pub use excerpt::{DiffHunk, DiffLine, DiffLineKind, Excerpt, ExcerptId, FileDiffStatus};

use std::collections::HashMap;

/// Continuous virtual document composing multiple file diff excerpts into a single canvas.
#[derive(Debug, Clone, Default)]
pub struct MultiBuffer {
    pub buffers: HashMap<BufferId, Buffer>,
    pub excerpts: Vec<Excerpt>,
    pub version: u64,
}

impl MultiBuffer {
    pub fn new() -> Self {
        Self {
            buffers: HashMap::new(),
            excerpts: Vec::new(),
            version: 0,
        }
    }

    pub fn add_buffer(&mut self, buffer: Buffer) -> BufferId {
        let id = buffer.id;
        self.buffers.insert(id, buffer);
        self.version = self.version.wrapping_add(1);
        id
    }

    pub fn buffer(&self, id: BufferId) -> Option<&Buffer> {
        self.buffers.get(&id)
    }

    pub fn buffer_mut(&mut self, id: BufferId) -> Option<&mut Buffer> {
        self.version = self.version.wrapping_add(1);
        self.buffers.get_mut(&id)
    }

    pub fn add_excerpt(&mut self, excerpt: Excerpt) {
        self.excerpts.push(excerpt);
        self.version = self.version.wrapping_add(1);
    }

    pub fn set_excerpts(&mut self, new_excerpts: Vec<Excerpt>) {
        self.excerpts = new_excerpts;
        self.version = self.version.wrapping_add(1);
    }

    pub fn clear(&mut self) {
        self.buffers.clear();
        self.excerpts.clear();
        self.version = self.version.wrapping_add(1);
    }

    /// Returns whether all excerpts for `file_path` are currently collapsed.
    pub fn is_file_collapsed(&self, file_path: &str) -> bool {
        let mut found = false;
        for ex in &self.excerpts {
            if ex.file_path == file_path {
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
        let old_first_idx = self.excerpts.iter().position(|e| e.file_path == file_path);
        let insertion_index = old_first_idx.unwrap_or_else(|| {
            self.excerpts
                .iter()
                .position(|e| e.file_path.as_str() > file_path)
                .unwrap_or(self.excerpts.len())
        });

        let old_buffer_ids: Vec<BufferId> = self
            .excerpts
            .iter()
            .filter(|e| e.file_path == file_path)
            .map(|e| e.buffer_id)
            .collect();

        self.excerpts.retain(|e| e.file_path != file_path);
        for id in old_buffer_ids {
            let still_used = self.excerpts.iter().any(|e| e.buffer_id == id);
            if !still_used {
                self.buffers.remove(&id);
            }
        }

        for buffer in new_buffers {
            self.buffers.insert(buffer.id, buffer);
        }

        let clamped_idx = insertion_index.min(self.excerpts.len());
        self.excerpts.splice(clamped_idx..clamped_idx, new_excerpts);
        self.version = self.version.wrapping_add(1);
    }

    /// Removes all excerpts and unused buffers belonging to `file_path`.
    pub fn remove_file(&mut self, file_path: &str) -> bool {
        let old_buffer_ids: Vec<BufferId> = self
            .excerpts
            .iter()
            .filter(|e| e.file_path == file_path)
            .map(|e| e.buffer_id)
            .collect();
        if old_buffer_ids.is_empty() {
            return false;
        }

        self.excerpts.retain(|e| e.file_path != file_path);
        for id in old_buffer_ids {
            let still_used = self.excerpts.iter().any(|e| e.buffer_id == id);
            if !still_used {
                self.buffers.remove(&id);
            }
        }
        self.version = self.version.wrapping_add(1);
        true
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
                    &excerpt.file_path,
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
        for excerpt in &self.excerpts[..excerpt_idx] {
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
        let buf = self.buffers.get(&loc.buffer_id)?;
        buf.line(loc.buffer_row)
    }

    /// Expands the excerpt at the given index upwards and/or downwards.
    pub fn expand_excerpt(&mut self, excerpt_idx: usize, up: usize, down: usize) -> (usize, usize) {
        if excerpt_idx >= self.excerpts.len() {
            return (0, 0);
        }

        let buffer_id = self.excerpts[excerpt_idx].buffer_id;
        let buf_line_count = self.buffers.get(&buffer_id).map_or(0, Buffer::line_count);

        let mut added_up = 0;
        let mut added_down = 0;

        let excerpt = &mut self.excerpts[excerpt_idx];
        if up > 0 {
            added_up = excerpt.expand_up(up, 0);
        }
        if down > 0 {
            added_down = excerpt.expand_down(down, buf_line_count);
        }

        self.merge_adjacent_excerpts();
        self.version = self.version.wrapping_add(1);
        (added_up, added_down)
    }

    /// Fully expands excerpt to cover the entire buffer.
    pub fn expand_excerpt_all(&mut self, excerpt_idx: usize) -> (usize, usize) {
        if excerpt_idx >= self.excerpts.len() {
            return (0, 0);
        }

        let excerpt = &self.excerpts[excerpt_idx];
        let buf_line_count = self
            .buffers
            .get(&excerpt.buffer_id)
            .map_or(0, Buffer::line_count);

        let up = excerpt.buffer_range.start;
        let down = buf_line_count.saturating_sub(excerpt.buffer_range.end);
        self.expand_excerpt(excerpt_idx, up, down)
    }

    /// Toggles collapsed state for all excerpts of a file.
    pub fn toggle_collapse(&mut self, excerpt_idx: usize) {
        if excerpt_idx >= self.excerpts.len() {
            return;
        }

        let target_file = self.excerpts[excerpt_idx].file_path.clone();
        let target_buffer_id = self.excerpts[excerpt_idx].buffer_id;
        let new_state = !self.excerpts[excerpt_idx].is_collapsed;

        for ex in &mut self.excerpts {
            if ex.buffer_id == target_buffer_id || ex.file_path == target_file {
                ex.is_collapsed = new_state;
            }
        }
        self.version = self.version.wrapping_add(1);
    }

    pub fn toggle_collapse_file(&mut self, file_path: &str) {
        if let Some(idx) = self.excerpts.iter().position(|e| e.file_path == file_path) {
            self.toggle_collapse(idx);
        }
    }

    pub fn collapse_all(&mut self) {
        for ex in &mut self.excerpts {
            ex.is_collapsed = true;
        }
        self.version = self.version.wrapping_add(1);
    }

    pub fn expand_all(&mut self) {
        for ex in &mut self.excerpts {
            ex.is_collapsed = false;
        }
        self.version = self.version.wrapping_add(1);
    }

    /// Merges contiguous or overlapping excerpts of the same file buffer.
    pub fn merge_adjacent_excerpts(&mut self) {
        if self.excerpts.len() <= 1 {
            return;
        }

        let mut merged: Vec<Excerpt> = Vec::with_capacity(self.excerpts.len());
        for excerpt in self.excerpts.drain(..) {
            if let Some(last) = merged.last_mut()
                && last.file_path == excerpt.file_path
                && last.buffer_id == excerpt.buffer_id
                && last.hunk.is_none()
                && excerpt.hunk.is_none()
                && last.is_collapsed == excerpt.is_collapsed
            {
                let disjoint = excerpt.buffer_range.start > last.buffer_range.end.saturating_add(2)
                    || last.buffer_range.start > excerpt.buffer_range.end.saturating_add(2);
                if !disjoint {
                    let combined_start = last.buffer_range.start.min(excerpt.buffer_range.start);
                    let combined_end = last.buffer_range.end.max(excerpt.buffer_range.end);
                    last.buffer_range = combined_start..combined_end;
                    continue;
                }
            }
            merged.push(excerpt);
        }
        self.excerpts = merged;
    }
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
        assert_eq!(loc0.file_path, "src/main.rs");
        assert_eq!(loc0.buffer_row, 0);

        let loc3 = mb.location_for_mb_row(3).expect("row 3 exists");
        assert_eq!(loc3.file_path, "src/lib.rs");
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

        // Out-of-order overlapping excerpts preserve the earliest start line,
        // and differing collapse states or diff hunks are never merged.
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
        let hunk = DiffHunk {
            old_range: 1..2,
            new_range: 1..2,
            lines: vec![DiffLine {
                old_lineno: Some(1),
                new_lineno: Some(1),
                kind: DiffLineKind::Unchanged,
                text: "a".into(),
                word_diff_ranges: None,
            }],
        };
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
}
