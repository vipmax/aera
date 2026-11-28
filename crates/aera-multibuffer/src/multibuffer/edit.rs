use super::buffer::{BufferId, BufferPoint};
use super::coordinate::MultiBufferPoint;
use std::collections::{HashSet, VecDeque};
use std::ops::Range;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Single text edit operation targeting a [`Buffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextEdit {
    pub buffer_id: BufferId,
    /// Range in the buffer AFTER the edit was applied.
    pub range: Range<BufferPoint>,
    /// Range in the buffer BEFORE the edit was applied.
    pub old_range: Option<Range<BufferPoint>>,
    pub old_text: String,
    pub new_text: String,
}

/// Atomic edit transaction carrying edits plus before/after cursor and selection state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditTransaction {
    pub timestamp: Instant,
    pub edits: Vec<TextEdit>,
    pub selection_before: Option<Range<MultiBufferPoint>>,
    pub selection_after: Option<Range<MultiBufferPoint>>,
    pub cursor_before: Option<MultiBufferPoint>,
    pub anchor_before: Option<MultiBufferPoint>,
    pub cursor_after: Option<MultiBufferPoint>,
    pub anchor_after: Option<MultiBufferPoint>,
    /// Marks plain typing edits eligible for typing-burst coalescing.
    pub is_typing: bool,
}

impl EditTransaction {
    pub fn new(edits: Vec<TextEdit>) -> Self {
        Self {
            timestamp: Instant::now(),
            edits,
            selection_before: None,
            selection_after: None,
            cursor_before: None,
            anchor_before: None,
            cursor_after: None,
            anchor_after: None,
            is_typing: false,
        }
    }
}

/// Manages undo and redo stacks for [`super::MultiBuffer`] edits with typing-burst coalescing.
#[derive(Debug, Clone)]
pub struct MultiBufferUndoManager {
    undo_stack: VecDeque<Arc<EditTransaction>>,
    redo_stack: VecDeque<Arc<EditTransaction>>,
    coalescing_allowed: bool,
    pub max_history: usize,
}

impl Default for MultiBufferUndoManager {
    fn default() -> Self {
        Self::new(1000)
    }
}

impl MultiBufferUndoManager {
    const TYPING_COALESCING_INTERVAL: Duration = Duration::from_secs(1);

    pub fn new(max_history: usize) -> Self {
        Self {
            undo_stack: VecDeque::new(),
            redo_stack: VecDeque::new(),
            coalescing_allowed: true,
            max_history: max_history.max(1),
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn push(&mut self, transaction: EditTransaction) {
        if self.coalescing_allowed
            && let Some(last) = self.undo_stack.back()
            && Self::can_coalesce(last, &transaction)
            && let Some(merged_arc) = self.undo_stack.back_mut()
        {
            let merged = Arc::make_mut(merged_arc);
            merged.edits.extend(transaction.edits);
            merged.timestamp = transaction.timestamp;
            merged.selection_after = transaction.selection_after;
            merged.cursor_after = transaction.cursor_after;
            merged.anchor_after = transaction.anchor_after;
        } else {
            if self.undo_stack.len() >= self.max_history {
                self.undo_stack.pop_front();
            }
            self.undo_stack.push_back(Arc::new(transaction));
        }
        self.redo_stack.clear();
        self.coalescing_allowed = true;
    }

    pub fn pop_undo(&mut self) -> Option<Arc<EditTransaction>> {
        let tx = self.undo_stack.pop_back()?;
        self.redo_stack.push_back(tx.clone());
        self.coalescing_allowed = false;
        Some(tx)
    }

    pub fn pop_redo(&mut self) -> Option<Arc<EditTransaction>> {
        let tx = self.redo_stack.pop_back()?;
        self.undo_stack.push_back(tx.clone());
        self.coalescing_allowed = false;
        Some(tx)
    }

    /// Removes transactions touching any buffer in `buffer_ids`.
    pub fn invalidate_buffers(&mut self, buffer_ids: &HashSet<BufferId>) {
        if buffer_ids.is_empty() {
            return;
        }
        self.undo_stack
            .retain(|tx| !tx.edits.iter().any(|e| buffer_ids.contains(&e.buffer_id)));
        self.redo_stack
            .retain(|tx| !tx.edits.iter().any(|e| buffer_ids.contains(&e.buffer_id)));
        self.coalescing_allowed = false;
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.coalescing_allowed = true;
    }

    fn can_coalesce(previous: &EditTransaction, next: &EditTransaction) -> bool {
        let (Some(prev_edit), Some(next_edit)) = (previous.edits.last(), next.edits.first()) else {
            return false;
        };
        let prev_is_empty_replace = prev_edit
            .old_range
            .as_ref()
            .is_some_and(|r| r.start == r.end);
        let next_is_empty_replace = next_edit
            .old_range
            .as_ref()
            .is_some_and(|r| r.start == r.end);
        previous.is_typing
            && next.is_typing
            && prev_edit.buffer_id == next_edit.buffer_id
            && prev_is_empty_replace
            && next_is_empty_replace
            && !prev_edit.new_text.contains('\n')
            && !next_edit.new_text.contains('\n')
            && previous.cursor_after.is_some()
            && previous.cursor_after == next.cursor_before
            && previous.anchor_after.is_none()
            && next.anchor_before.is_none()
            && next.timestamp >= previous.timestamp
            && next.timestamp.duration_since(previous.timestamp) <= Self::TYPING_COALESCING_INTERVAL
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typing_tx(buf: BufferId, col_before: usize, ch: &str, ts: Instant) -> EditTransaction {
        let col_after = col_before + ch.len();
        EditTransaction {
            timestamp: ts,
            edits: vec![TextEdit {
                buffer_id: buf,
                range: BufferPoint::new(0, col_before)..BufferPoint::new(0, col_after),
                old_range: Some(BufferPoint::new(0, col_before)..BufferPoint::new(0, col_before)),
                old_text: String::new(),
                new_text: ch.to_string(),
            }],
            selection_before: Some(
                MultiBufferPoint::new(0, col_before)..MultiBufferPoint::new(0, col_before),
            ),
            selection_after: Some(
                MultiBufferPoint::new(0, col_after)..MultiBufferPoint::new(0, col_after),
            ),
            cursor_before: Some(MultiBufferPoint::new(0, col_before)),
            anchor_before: None,
            cursor_after: Some(MultiBufferPoint::new(0, col_after)),
            anchor_after: None,
            is_typing: true,
        }
    }

    #[test]
    fn coalesces_adjacent_typing_burst_and_breaks_on_delay_or_newline() {
        let mut mgr = MultiBufferUndoManager::new(100);
        let buf = BufferId::new();
        let t0 = Instant::now();

        mgr.push(typing_tx(buf, 0, "a", t0));
        mgr.push(typing_tx(buf, 1, "b", t0 + Duration::from_millis(120)));
        mgr.push(typing_tx(buf, 2, "c", t0 + Duration::from_millis(240)));

        // Different buffer or >1s gap creates a separate transaction.
        mgr.push(typing_tx(buf, 3, "d", t0 + Duration::from_millis(1500)));

        let second = mgr.pop_undo().expect("delayed tx");
        assert_eq!(second.edits.len(), 1);
        assert_eq!(second.edits[0].new_text, "d");

        let first = mgr.pop_undo().expect("coalesced burst");
        assert_eq!(first.edits.len(), 3);
        assert_eq!(first.cursor_before, Some(MultiBufferPoint::new(0, 0)));
        assert_eq!(first.cursor_after, Some(MultiBufferPoint::new(0, 3)));
        assert!(!mgr.can_undo());
        assert!(mgr.can_redo());

        // Redo restores in order.
        let r1 = mgr.pop_redo().expect("redo burst");
        assert_eq!(r1.edits.len(), 3);
    }

    #[test]
    fn invalidates_transactions_targeting_removed_buffer() {
        let mut mgr = MultiBufferUndoManager::new(100);
        let b1 = BufferId::new();
        let b2 = BufferId::new();
        let t0 = Instant::now();
        mgr.push(typing_tx(b1, 0, "x", t0));
        mgr.push(typing_tx(b2, 0, "y", t0 + Duration::from_millis(50)));

        let mut invalid = HashSet::new();
        invalid.insert(b1);
        mgr.invalidate_buffers(&invalid);

        assert!(mgr.can_undo());
        let tx = mgr.pop_undo().expect("b2 tx preserved");
        assert_eq!(tx.edits[0].buffer_id, b2);
        assert!(!mgr.can_undo());
    }
}
