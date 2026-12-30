//! Undo/redo history for the virtual editor.

use super::buffer::{RopeBuffer, VirtualEditDelta};
use super::state::VirtualEditorState;
use std::collections::VecDeque;
use std::time::{Duration, Instant};

const DEFAULT_MAX_OPS: usize = 500;
const DEFAULT_MAX_BYTES: usize = 8 * 1024 * 1024;
const DEFAULT_COALESCE_WINDOW: Duration = Duration::from_millis(750);

/// Mutation intent used for history coalescing rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditIntent {
    Insert,
    DeleteBackward,
    DeleteForward,
    Paste,
    Cut,
    ImeCommit,
    Other,
}

#[derive(Clone, Debug)]
struct EditRecord {
    start: usize,
    deleted: String,
    inserted: String,
    intent: EditIntent,
    before_cursor: usize,
    after_cursor: usize,
    before_anchor: Option<usize>,
    after_anchor: Option<usize>,
    at: Instant,
}

/// Captured mutation metadata to persist into undo history.
#[derive(Clone, Debug)]
pub(crate) struct RecordedEdit {
    pub(crate) start: usize,
    pub(crate) deleted: String,
    pub(crate) inserted: String,
    pub(crate) intent: EditIntent,
    pub(crate) before_cursor: usize,
    /// Selection anchor before the edit, so undo reselects replaced text.
    pub(crate) before_anchor: Option<usize>,
    pub(crate) after_cursor: usize,
    pub(crate) at: Instant,
}

fn op_bytes(op: &EditRecord) -> usize {
    op.deleted.len().saturating_add(op.inserted.len())
}

/// Snapshot of undo/redo history counters for local perf logging.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct HistoryPerfStats {
    pub(crate) undo_len: usize,
    pub(crate) redo_len: usize,
    pub(crate) undo_bytes: usize,
    pub(crate) redo_invalidations: u64,
    pub(crate) coalesced_edits: u64,
    pub(crate) trim_evictions: u64,
    pub(crate) redo_hits: u64,
    pub(crate) redo_misses: u64,
}

/// Operation-based undo/redo stack with bounded memory.
#[derive(Debug)]
pub(crate) struct VirtualEditorHistory {
    undo: VecDeque<EditRecord>,
    redo: Vec<EditRecord>,
    undo_bytes: usize,
    redo_invalidations: u64,
    coalesced_edits: u64,
    trim_evictions: u64,
    redo_hits: u64,
    redo_misses: u64,
    max_ops: usize,
    max_bytes: usize,
    coalesce_window: Duration,
}

impl Default for VirtualEditorHistory {
    fn default() -> Self {
        Self {
            undo: VecDeque::new(),
            redo: Vec::new(),
            undo_bytes: 0,
            redo_invalidations: 0,
            coalesced_edits: 0,
            trim_evictions: 0,
            redo_hits: 0,
            redo_misses: 0,
            max_ops: DEFAULT_MAX_OPS,
            max_bytes: DEFAULT_MAX_BYTES,
            coalesce_window: DEFAULT_COALESCE_WINDOW,
        }
    }
}

impl VirtualEditorHistory {
    /// Size of the stored edit payloads on both sides of the history cursor.
    ///
    /// # Returns
    /// The total number of bytes of inserted and deleted text.
    pub(crate) fn retained_bytes(&self) -> usize {
        self.undo_bytes + self.redo.iter().map(op_bytes).sum::<usize>()
    }

    /// Record a text mutation in undo history.
    pub(crate) fn record_edit(&mut self, edit: RecordedEdit) {
        if edit.deleted.is_empty() && edit.inserted.is_empty() {
            return;
        }
        if !self.redo.is_empty() {
            self.redo_invalidations = self
                .redo_invalidations
                .saturating_add(self.redo.len() as u64);
            self.redo.clear();
        }
        let incoming = EditRecord {
            start: edit.start,
            deleted: edit.deleted,
            inserted: edit.inserted,
            intent: edit.intent,
            before_cursor: edit.before_cursor,
            after_cursor: edit.after_cursor,
            before_anchor: edit.before_anchor,
            after_anchor: None,
            at: edit.at,
        };
        if let Some(last) = self.undo.back_mut() {
            if Self::can_coalesce(last, &incoming, self.coalesce_window) {
                self.coalesced_edits = self.coalesced_edits.saturating_add(1);
                self.undo_bytes = self.undo_bytes.saturating_sub(op_bytes(last));
                Self::coalesce_into(last, incoming);
                self.undo_bytes = self.undo_bytes.saturating_add(op_bytes(last));
                self.trim_undo();
                return;
            }
        }
        self.undo_bytes = self.undo_bytes.saturating_add(op_bytes(&incoming));
        self.undo.push_back(incoming);
        self.trim_undo();
    }

    /// Attach directional selection endpoints to the last indivisible block edit.
    ///
    /// # Arguments
    /// - `before`: Selection anchor before the edit.
    /// - `after`: Selection anchor after the edit.
    /// - `cursor`: Caret after the edit.
    pub(crate) fn finish_selection_edit(
        &mut self,
        before: Option<usize>,
        after: Option<usize>,
        cursor: usize,
    ) {
        if let Some(edit) = self.undo.back_mut() {
            edit.before_anchor = before;
            edit.after_anchor = after;
            edit.after_cursor = cursor;
        }
    }

    fn can_coalesce(previous: &EditRecord, next: &EditRecord, window: Duration) -> bool {
        if previous.intent != next.intent || next.at.saturating_duration_since(previous.at) > window
        {
            return false;
        }
        match previous.intent {
            EditIntent::Insert => {
                // Typing extends text typed over a selection, so one undo
                // restores that selection; a new replacement starts a step.
                if !next.deleted.is_empty()
                    || previous.inserted.len() >= 256
                    || previous.inserted.ends_with(['\r', '\n'])
                    || next.inserted.contains(['\r', '\n'])
                {
                    return false;
                }
                next.start == previous.after_cursor
            }
            EditIntent::DeleteBackward | EditIntent::DeleteForward => {
                // A selection deletion owns its own directional undo endpoints.
                if previous.before_anchor.is_some()
                    || next.before_anchor.is_some()
                    || !previous.inserted.is_empty()
                    || !next.inserted.is_empty()
                {
                    return false;
                }
                if previous.intent == EditIntent::DeleteBackward {
                    next.start.saturating_add(next.deleted.chars().count()) == previous.start
                } else {
                    next.start == previous.start
                }
            }
            _ => false,
        }
    }

    fn coalesce_into(previous: &mut EditRecord, next: EditRecord) {
        match previous.intent {
            EditIntent::Insert => {
                previous.inserted.push_str(next.inserted.as_str());
                previous.after_cursor = next.after_cursor;
                previous.at = next.at;
            }
            EditIntent::DeleteBackward => {
                let mut merged = String::with_capacity(next.deleted.len() + previous.deleted.len());
                merged.push_str(next.deleted.as_str());
                merged.push_str(previous.deleted.as_str());
                previous.start = next.start;
                previous.deleted = merged;
                previous.after_cursor = next.after_cursor;
                previous.at = next.at;
            }
            EditIntent::DeleteForward => {
                previous.deleted.push_str(next.deleted.as_str());
                previous.after_cursor = next.after_cursor;
                previous.at = next.at;
            }
            _ => {}
        }
    }

    /// Evict the oldest undo records until history fits its bounds.
    ///
    /// The newest record is never evicted, so one edit larger than `max_bytes`,
    /// such as indenting a whole multi-megabyte paste, stays undoable and the
    /// byte bound becomes that single edit.
    fn trim_undo(&mut self) {
        while self.undo.len() > 1
            && (self.undo.len() > self.max_ops || self.undo_bytes > self.max_bytes)
        {
            let Some(removed) = self.undo.pop_front() else {
                break;
            };
            self.undo_bytes = self.undo_bytes.saturating_sub(op_bytes(&removed));
            self.trim_evictions = self.trim_evictions.saturating_add(1);
        }
    }

    /// Replay an edit, forward on redo and backward on undo.
    ///
    /// # Arguments
    /// - `buffer`: Target of the replayed edit.
    /// - `state`: Editor state that receives the recorded selection.
    /// - `redo`: True to replay forward, false to undo.
    ///
    /// # Returns
    /// The edit delta, or `None` when the requested history is empty.
    pub(crate) fn replay(
        &mut self,
        buffer: &mut RopeBuffer,
        state: &mut VirtualEditorState,
        redo: bool,
    ) -> Option<VirtualEditDelta> {
        let op = if redo {
            let Some(op) = self.redo.pop() else {
                self.redo_misses = self.redo_misses.saturating_add(1);
                return None;
            };
            self.redo_hits = self.redo_hits.saturating_add(1);
            op
        } else {
            self.undo.pop_back()?
        };
        let (removed, replacement, cursor, anchor) = if redo {
            (&op.deleted, &op.inserted, op.after_cursor, op.after_anchor)
        } else {
            (
                &op.inserted,
                &op.deleted,
                op.before_cursor,
                op.before_anchor,
            )
        };
        let end = op.start.saturating_add(removed.chars().count());
        let delta = buffer.replace_char_range(op.start..end, replacement);
        state.restore_selection(cursor, anchor, buffer.len_chars());

        if redo {
            self.undo_bytes = self.undo_bytes.saturating_add(op_bytes(&op));
            self.undo.push_back(op);
            self.trim_undo();
        } else {
            self.undo_bytes = self.undo_bytes.saturating_sub(op_bytes(&op));
            self.redo.push(op);
        }
        delta
    }

    /// Return a point-in-time snapshot of history counters.
    ///
    /// # Returns
    /// Current queue lengths and counters used by perf logging.
    pub(crate) fn perf_stats(&self) -> HistoryPerfStats {
        HistoryPerfStats {
            undo_len: self.undo.len(),
            redo_len: self.redo.len(),
            undo_bytes: self.undo_bytes,
            redo_invalidations: self.redo_invalidations,
            coalesced_edits: self.coalesced_edits,
            trim_evictions: self.trim_evictions,
            redo_hits: self.redo_hits,
            redo_misses: self.redo_misses,
        }
    }

    #[cfg(test)]
    fn undo_len(&self) -> usize {
        self.undo.len()
    }

    #[cfg(test)]
    fn redo_len(&self) -> usize {
        self.redo.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_contiguous_delete_coalesces(
        intent: EditIntent,
        edits: [(usize, &str, usize, usize); 2],
    ) {
        let mut buffer = RopeBuffer::new("abcde");
        let mut state = VirtualEditorState::default();
        let mut history = VirtualEditorHistory::default();
        let now = Instant::now();

        for (index, (start, deleted, before_cursor, after_cursor)) in edits.into_iter().enumerate()
        {
            let end = start.saturating_add(deleted.chars().count());
            let _ = buffer.replace_char_range(start..end, "");
            history.record_edit(RecordedEdit {
                start,
                deleted: deleted.to_string(),
                inserted: String::new(),
                intent,
                before_cursor,
                before_anchor: None,
                after_cursor,
                at: now + Duration::from_millis((index as u64) * 10),
            });
        }

        assert_eq!(history.undo_len(), 1);
        assert!(history.replay(&mut buffer, &mut state, false).is_some());
        assert_eq!(buffer.to_string(), "abcde");
    }

    #[test]
    fn coalesces_adjacent_typing() {
        let mut history = VirtualEditorHistory::default();
        let now = Instant::now();
        history.record_edit(RecordedEdit {
            start: 0,
            deleted: String::new(),
            inserted: "h".to_string(),
            intent: EditIntent::Insert,
            before_cursor: 0,
            before_anchor: None,
            after_cursor: 1,
            at: now,
        });
        history.record_edit(RecordedEdit {
            start: 1,
            deleted: String::new(),
            inserted: "i".to_string(),
            intent: EditIntent::Insert,
            before_cursor: 1,
            before_anchor: None,
            after_cursor: 2,
            at: now + Duration::from_millis(10),
        });
        assert_eq!(history.undo_len(), 1);
        for (i, text) in ["\n", "x"].into_iter().enumerate() {
            history.record_edit(RecordedEdit {
                start: 2 + i,
                deleted: String::new(),
                inserted: text.into(),
                intent: EditIntent::Insert,
                before_cursor: 2 + i,
                before_anchor: None,
                after_cursor: 3 + i,
                at: now + Duration::from_millis(20 + i as u64),
            });
        }
        assert_eq!(history.undo_len(), 3);
    }

    #[test]
    fn undo_and_redo_roundtrip() {
        let mut buffer = RopeBuffer::new("abc");
        let mut state = VirtualEditorState::default();
        let mut history = VirtualEditorHistory::default();
        let now = Instant::now();
        let _ = buffer.replace_char_range(1..2, "XYZ");
        history.record_edit(RecordedEdit {
            start: 1,
            deleted: "b".to_string(),
            inserted: "XYZ".to_string(),
            intent: EditIntent::Other,
            before_cursor: 1,
            before_anchor: None,
            after_cursor: 4,
            at: now,
        });

        assert!(history.replay(&mut buffer, &mut state, false).is_some());
        assert_eq!(buffer.to_string(), "abc");
        assert!(history.replay(&mut buffer, &mut state, true).is_some());
        assert_eq!(buffer.to_string(), "aXYZc");
        assert_eq!(history.redo_len(), 0);
        let perf = history.perf_stats();
        assert_eq!(perf.redo_hits, 1);
        assert_eq!(perf.redo_misses, 0);
    }

    #[test]
    fn redo_cache_invalidation_and_miss_are_counted() {
        let mut buffer = RopeBuffer::new("ab");
        let mut state = VirtualEditorState::default();
        let mut history = VirtualEditorHistory::default();
        let now = Instant::now();

        let _ = buffer.replace_char_range(1..2, "X");
        history.record_edit(RecordedEdit {
            start: 1,
            deleted: "b".to_string(),
            inserted: "X".to_string(),
            intent: EditIntent::Other,
            before_cursor: 1,
            before_anchor: None,
            after_cursor: 2,
            at: now,
        });
        assert!(history.replay(&mut buffer, &mut state, false).is_some());

        history.record_edit(RecordedEdit {
            start: 1,
            deleted: String::new(),
            inserted: "y".to_string(),
            intent: EditIntent::Insert,
            before_cursor: 1,
            before_anchor: None,
            after_cursor: 2,
            at: now + Duration::from_millis(5),
        });

        let perf = history.perf_stats();
        assert_eq!(perf.redo_invalidations, 1);
        assert!(history.replay(&mut buffer, &mut state, true).is_none());
        assert_eq!(history.perf_stats().redo_misses, 1);
    }

    #[test]
    fn coalesces_contiguous_deletes() {
        let cases = [
            (EditIntent::DeleteBackward, [(4, "e", 5, 4), (3, "d", 4, 3)]),
            (EditIntent::DeleteForward, [(2, "c", 2, 2), (2, "d", 2, 2)]),
        ];
        for (intent, edits) in cases {
            assert_contiguous_delete_coalesces(intent, edits);
        }
    }

    #[test]
    fn does_not_coalesce_non_contiguous_backspace_deletes() {
        let mut history = VirtualEditorHistory::default();
        let now = Instant::now();

        history.record_edit(RecordedEdit {
            start: 4,
            deleted: "x".to_string(),
            inserted: String::new(),
            intent: EditIntent::DeleteBackward,
            before_cursor: 5,
            before_anchor: None,
            after_cursor: 4,
            at: now,
        });
        history.record_edit(RecordedEdit {
            start: 1,
            deleted: "y".to_string(),
            inserted: String::new(),
            intent: EditIntent::DeleteBackward,
            before_cursor: 2,
            before_anchor: None,
            after_cursor: 1,
            at: now + Duration::from_millis(10),
        });

        assert_eq!(history.undo_len(), 2);
    }

    #[test]
    fn trim_evicts_oldest_undo_operations() {
        let mut buffer = RopeBuffer::new("");
        let mut state = VirtualEditorState::default();
        let mut history = VirtualEditorHistory::default();
        let now = Instant::now();

        for index in 0..=500 {
            let inserted = if index == 0 { "A" } else { "b" };
            let start = buffer.len_chars();
            let _ = buffer.replace_char_range(start..start, inserted);
            history.record_edit(RecordedEdit {
                start,
                deleted: String::new(),
                inserted: inserted.to_string(),
                intent: EditIntent::Other,
                before_cursor: start,
                before_anchor: None,
                after_cursor: start + 1,
                at: now + Duration::from_millis(index as u64),
            });
        }

        assert_eq!(history.undo_len(), 500);
        assert_eq!(history.perf_stats().trim_evictions, 1);

        for _ in 0..500 {
            assert!(history.replay(&mut buffer, &mut state, false).is_some());
        }
        assert_eq!(buffer.to_string(), "A");
        assert!(history.replay(&mut buffer, &mut state, false).is_none());
    }

    #[test]
    fn edit_larger_than_byte_cap_stays_undoable() {
        // Indenting or replacing a whole multi-megabyte paste records one edit
        // above the byte cap. It evicts older steps, but never itself.
        let mut buffer = RopeBuffer::new("abc");
        let mut state = VirtualEditorState::default();
        let mut history = VirtualEditorHistory {
            max_bytes: 8,
            ..VirtualEditorHistory::default()
        };
        let now = Instant::now();
        for (index, (range, inserted)) in [(3..3, "E"), (0..4, "    abcE")].into_iter().enumerate()
        {
            let deleted = buffer.slice_chars(range.clone());
            let _ = buffer.replace_char_range(range.clone(), inserted);
            history.record_edit(RecordedEdit {
                start: range.start,
                deleted,
                inserted: inserted.to_string(),
                intent: EditIntent::Other,
                before_cursor: range.end,
                before_anchor: (!range.is_empty()).then_some(range.start),
                after_cursor: range.start + inserted.chars().count(),
                at: now + Duration::from_millis(index as u64),
            });
        }
        assert_eq!(history.undo_len(), 1);
        assert_eq!(history.perf_stats().trim_evictions, 1);

        // Redo pushes the oversized edit back through the same bound.
        for _ in 0..2 {
            assert!(history.replay(&mut buffer, &mut state, false).is_some());
            assert_eq!(buffer.to_string(), "abcE");
            assert_eq!((state.cursor(), state.anchor()), (4, Some(0)));
            assert!(history.replay(&mut buffer, &mut state, false).is_none());
            assert!(history.replay(&mut buffer, &mut state, true).is_some());
            assert_eq!(buffer.to_string(), "    abcE");
            assert_eq!(history.undo_len(), 1);
        }
    }
}
