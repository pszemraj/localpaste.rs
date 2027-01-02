//! Helpers for workflows that queue an action behind content/metadata saves.

use super::{LocalPasteApp, SaveStatus};
use std::time::Instant;

impl LocalPasteApp {
    /// Save both fields and resume a failed switch, even if autosave completed the repair.
    pub(super) fn save_current_draft(&mut self) {
        // A later explicit Save supersedes the queued one, including a revert.
        self.queued_save = None;
        if (self.save_in_flight && self.save_status == SaveStatus::Dirty)
            || (self.metadata_save_in_flight
                && (self.metadata_request_changed() || self.language_and_body_changed()))
        {
            self.queued_save = self.selected_id.clone().map(|id| {
                self.draft_write(
                    id,
                    self.save_status == SaveStatus::Dirty,
                    self.metadata_dirty
                        || self.metadata_request_changed()
                        || self.language_and_body_changed(),
                )
            });
        } else {
            self.save_now();
            self.save_metadata_now();
        }
        // Only the write waits for the previous reply. Input after a retry
        // already belongs to the target, even on the next native frame.
        self.resume_failed_switch();
    }

    /// Dispatch a newer explicit Save once, after both older replies have arrived.
    pub(super) fn continue_queued_save(&mut self) {
        if self.save_in_flight || self.metadata_save_in_flight {
            return;
        }
        if let Some(write) = self
            .queued_save
            .take()
            .filter(|write| write.epoch == self.active_buffer_epoch)
        {
            self.dispatch_draft_write(write, "Save");
            self.resume_failed_switch();
        }
    }

    /// Dispatches outstanding saves before a selection or delete transition.
    ///
    /// # Returns
    /// Whether every required save is queued or already awaits acknowledgment.
    pub(super) fn dispatch_deferred_saves(&mut self) -> bool {
        // A combined patch must wait for both older channels. Selection, close
        // and delete check the dirty draft again when those requests settle.
        if self.queued_save.is_some()
            || (self.language_and_body_changed()
                && (self.save_in_flight || self.metadata_save_in_flight))
        {
            return true;
        }
        let save_content = self.save_status == SaveStatus::Dirty;
        let save_metadata = self.metadata_dirty;
        if save_content {
            self.save_now();
        }
        if save_metadata {
            self.save_metadata_now();
        }
        if (save_content && !self.save_in_flight)
            || (save_metadata && !self.metadata_save_in_flight)
        {
            rollback_deferred_save_dispatches(self, save_content, save_metadata);
            return false;
        }
        true
    }
}

/// Rolls back local in-flight flags after a multi-save deferred workflow fails.
///
/// # Arguments
/// - `app`: App state containing the save flags to restore.
/// - `content_save_needed`: Whether the workflow attempted to dispatch a content save.
/// - `metadata_save_needed`: Whether the workflow attempted to dispatch a metadata save.
pub(super) fn rollback_deferred_save_dispatches(
    app: &mut LocalPasteApp,
    content_save_needed: bool,
    metadata_save_needed: bool,
) {
    if content_save_needed && app.save_in_flight {
        app.save_in_flight = false;
        app.save_status = SaveStatus::Dirty;
        app.save_request_revision = None;
        if app.last_edit_at.is_none() {
            app.last_edit_at = Some(Instant::now());
        }
    }
    if metadata_save_needed && app.metadata_save_in_flight {
        app.metadata_save_in_flight = false;
        app.metadata_dirty = true;
        app.metadata_save_request = None;
    }
}
