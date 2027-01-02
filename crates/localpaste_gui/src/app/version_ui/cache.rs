//! Snapshot and diff-preview caches for detached version dialogs.

use super::super::{editor::EditorLineIndex, LocalPasteApp};
use crate::app::ui::diff_modal::{
    inline_diff_preview_from_response, InlineDiffPreview, MAX_INLINE_DIFF_BYTES,
};
use crate::backend::CoreCmd;
use localpaste_core::diff::DiffResponse;

/// Text and line offsets used to paint a detached snapshot.
#[derive(Debug, Clone, Default)]
pub(in crate::app) struct SnapshotPreview {
    key: Option<SnapshotKey>,
    pub(in crate::app) text: String,
    pub(in crate::app) lines: EditorLineIndex,
}

/// Selected source for a detached preview.
#[derive(Clone, Copy)]
pub(in crate::app) enum SnapshotSource {
    WorkingCopy,
    History,
}

/// Identity of the source text underlying a rendered preview.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SnapshotKey {
    WorkingCopy {
        paste_id: String,
        buffer_epoch: u64,
        revision: u64,
        text_len: usize,
    },
    History {
        paste_id: String,
        version_id_ms: u64,
        len: usize,
    },
}

impl SnapshotPreview {
    /// Clear the cache key, rendered text and line offsets together.
    pub(super) fn clear(&mut self) {
        self.key = None;
        self.text.clear();
        self.lines.reset();
    }

    fn sync(&mut self, key: Option<SnapshotKey>, text: impl FnOnce() -> String) -> bool {
        let Some(key) = key else {
            self.clear();
            return false;
        };
        if self.key.as_ref() == Some(&key) {
            return false;
        }
        self.text = text();
        self.lines.rebuild(&self.text);
        self.key = Some(key);
        true
    }
}

/// Current diff request and its cached output, invalidated together.
#[derive(Debug, Clone, Default)]
pub(in crate::app) struct DiffPreview {
    key: Option<SnapshotKey>,
    pending_request: Option<u64>,
    pub(in crate::app) preview: Option<InlineDiffPreview>,
}

impl LocalPasteApp {
    /// Advances the active-buffer identity token after a full buffer replacement.
    ///
    /// # Notes
    /// Editor revisions cover incremental edits, but selection changes and load
    /// acks can replace the entire buffer while resetting revision counters.
    pub(in crate::app) fn bump_active_buffer_epoch(&mut self) {
        self.queued_save = None;
        self.active_buffer_epoch = self.active_buffer_epoch.wrapping_add(1);
        self.version_ui.active_snapshot.clear();
    }

    fn active_snapshot_cache_key(&self) -> Option<SnapshotKey> {
        Some(SnapshotKey::WorkingCopy {
            paste_id: self.selected_id.clone()?,
            buffer_epoch: self.active_buffer_epoch,
            revision: self.active_revision(),
            text_len: self.active_text_len_bytes(),
        })
    }

    /// Refreshes a detached preview when the source snapshot changes.
    ///
    /// # Arguments
    /// - `source`: Active working copy or a loaded historical snapshot.
    ///
    /// # Returns
    /// Whether the preview materialized a new copy of the source text.
    pub(in crate::app) fn sync_snapshot_preview(&mut self, source: SnapshotSource) -> bool {
        match source {
            SnapshotSource::WorkingCopy => {
                let key = self.active_snapshot_cache_key();
                let buffer = &self.virtual_editor_buffer;
                self.version_ui
                    .active_snapshot
                    .sync(key, || buffer.to_string())
            }
            SnapshotSource::History => {
                let snapshot = self.version_ui.history_snapshot.as_ref();
                let key = snapshot.map(|snapshot| SnapshotKey::History {
                    paste_id: snapshot.paste_id.clone(),
                    version_id_ms: snapshot.version_id_ms,
                    len: snapshot.len,
                });
                self.version_ui.history_preview.sync(key, || {
                    snapshot.map_or_else(String::new, |snapshot| snapshot.content.clone())
                })
            }
        }
    }

    /// Refreshes detached diff preview state when the left or right side changes.
    ///
    /// At most one worker diff request stays in flight. While a request is pending,
    /// newer editor revisions wait for that result to drain and then enqueue the
    /// freshest preview on the next repaint.
    ///
    /// # Returns
    /// `true` when preview state changed or a fresh worker request was queued.
    pub(in crate::app) fn sync_diff_preview_cache(&mut self) -> bool {
        let Some(lhs_cache_key) = self.active_snapshot_cache_key() else {
            self.version_ui.active_snapshot.clear();
            self.version_ui.diff = Default::default();
            return false;
        };
        let Some(rhs) = self.version_ui.diff_target_paste.as_ref() else {
            self.version_ui.diff = Default::default();
            return false;
        };
        // Loading a target clears the request and cached preview, so here only
        // changes to the active snapshot can invalidate the current pair.
        if self.version_ui.diff.key.as_ref() == Some(&lhs_cache_key) {
            return false;
        }

        let lhs_bytes = self.active_text_len_bytes();
        let rhs_bytes = rhs.content.len();
        if lhs_bytes.saturating_add(rhs_bytes) > MAX_INLINE_DIFF_BYTES {
            self.version_ui.diff.preview = Some(InlineDiffPreview::TooLarge {
                lhs_bytes,
                rhs_bytes,
            });
            self.version_ui.diff.key = Some(lhs_cache_key);
            self.version_ui.diff.pending_request = None;
            return true;
        }

        if self.version_ui.diff.pending_request.is_some() {
            return false;
        }

        let right_text = rhs.content.clone();
        let buffer = &self.virtual_editor_buffer;
        self.version_ui
            .active_snapshot
            .sync(Some(lhs_cache_key.clone()), || buffer.to_string());
        self.version_ui.diff_preview_request_seq =
            self.version_ui.diff_preview_request_seq.wrapping_add(1);
        let request_id = self.version_ui.diff_preview_request_seq;
        if !self.dispatch_backend_cmd(CoreCmd::ComputeDiffPreview {
            request_id,
            left_text: self.version_ui.active_snapshot.text.clone(),
            right_text,
        }) {
            self.version_ui.diff = Default::default();
            self.notify("Diff preview failed: backend unavailable.", None);
            return false;
        }
        self.version_ui.diff.key = Some(lhs_cache_key);
        self.version_ui.diff.pending_request = Some(request_id);
        self.version_ui.diff.preview = None;
        true
    }

    /// Applies a completed detached diff preview response for the active request.
    ///
    /// Stale worker replies are ignored so background diff jobs cannot overwrite
    /// a newer modal request after the target or editor snapshot changed.
    ///
    /// # Arguments
    /// - `request_id`: Worker request id associated with the currently active modal preview.
    /// - `diff`: Worker-computed unified diff payload for that request.
    pub(in crate::app) fn apply_diff_preview_response(
        &mut self,
        request_id: u64,
        diff: DiffResponse,
    ) {
        if self.version_ui.diff.pending_request != Some(request_id) {
            return;
        }
        self.version_ui.diff.pending_request = None;
        self.version_ui.diff.preview = Some(inline_diff_preview_from_response(diff));
    }
}
