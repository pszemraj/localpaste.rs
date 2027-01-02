//! Delete workflows that must coordinate with local editor save state.

use super::{DraftAction, LocalPasteApp, SaveStatus, SelectedDeleteTransition};
use crate::backend::CoreCmd;

/// Status explaining why discovery retains input during a selected-paste delete.
pub(super) const SELECTED_DELETE_TRANSITION_BLOCKED_STATUS: &str =
    "Finishing deletion before returning to the editor...";

/// Backend result that can complete a pending deletion of the selected paste.
pub(super) enum SelectedDeleteOutcome {
    Delete,
    Replacement,
    Missing,
}

impl LocalPasteApp {
    /// Applies a delete acknowledgement and retains picker ownership through replacement loading.
    ///
    /// # Arguments
    /// - `id`: Paste whose deletion has completed.
    ///
    /// # Returns
    /// Whether the deleted paste was selected.
    pub(super) fn apply_paste_deleted(&mut self, id: &str) -> bool {
        let deleted_index = self.pastes.iter().position(|paste| paste.id == id);
        let was_selected = self.selected_id.as_deref() == Some(id);
        let selected_delete_transition =
            self.take_selected_delete_transition(id, SelectedDeleteOutcome::Delete);
        let requested_replacement_id = self
            .pending_selection_id
            .clone()
            .filter(|pending_id| pending_id != id);
        self.all_pastes.retain(|paste| paste.id != id);
        self.pastes.retain(|paste| paste.id != id);
        self.palette_search_results.retain(|paste| paste.id != id);
        self.clear_pending_palette_copy_for(id);
        self.clear_picker_selection_context_for(id);
        if was_selected {
            let replacement_id = requested_replacement_id.or_else(|| {
                deleted_index.and_then(|index| {
                    self.pastes
                        .get(index)
                        .or_else(|| index.checked_sub(1).and_then(|prev| self.pastes.get(prev)))
                        .map(|paste| paste.id.clone())
                })
            });
            self.clear_selection();
            if let Some(replacement_id) = replacement_id.filter(|_| !self.creating_editor()) {
                let transition = selected_delete_transition.map(|mut transition| {
                    transition.replacement_id = Some(replacement_id.clone());
                    transition
                });
                if self.select_paste(replacement_id) && transition.is_some() {
                    self.selected_delete_transition = transition;
                }
            }
        }
        self.closed_histories.retain(|(key, _, _)| key != id);
        was_selected
    }

    /// Whether a selected-paste delete still owns keyboard and selection state.
    ///
    /// # Returns
    /// `true` until the accepted delete and replacement load have settled.
    pub(super) fn selected_delete_transition_active(&self) -> bool {
        self.selected_delete_transition.is_some()
    }

    /// Starts the ownership fence for a selected paste deleted by any surface.
    fn begin_selected_delete_transition(&mut self, deleted_id: String) {
        self.selected_delete_transition = Some(SelectedDeleteTransition {
            deleted_id,
            replacement_id: None,
        });
    }

    /// Reports the shared status while the selected-paste delete is settling.
    pub(super) fn set_selected_delete_transition_blocked_status(&mut self) {
        self.notify(SELECTED_DELETE_TRANSITION_BLOCKED_STATUS, None);
    }

    /// Ends a selected-paste delete transition when the outcome matches its target.
    ///
    /// # Arguments
    /// - `id`: Paste named in the result.
    /// - `outcome`: Stage to match against the pending transition.
    ///
    /// # Returns
    /// The completed transition so a successful delete can hand off to a replacement.
    pub(super) fn take_selected_delete_transition(
        &mut self,
        id: &str,
        outcome: SelectedDeleteOutcome,
    ) -> Option<SelectedDeleteTransition> {
        let matches = self
            .selected_delete_transition
            .as_ref()
            .is_some_and(|transition| {
                let replacement = transition.replacement_id.as_deref();
                match outcome {
                    SelectedDeleteOutcome::Delete => transition.deleted_id == id,
                    SelectedDeleteOutcome::Replacement => replacement == Some(id),
                    SelectedDeleteOutcome::Missing => {
                        replacement.unwrap_or(&transition.deleted_id) == id
                    }
                }
            });
        if matches {
            self.selected_delete_transition.take()
        } else {
            None
        }
    }

    /// Sends a delete command for `id` and reports whether dispatch succeeded.
    /// # Returns
    /// `true` when the backend command was queued or accepted for deferred dispatch, otherwise `false`.
    pub(super) fn send_delete_paste(&mut self, id: String) -> bool {
        if (self.selected_id.as_deref() == Some(&id)
            || self.pending_selection_id.as_deref() == Some(&id))
            && self.block_discarding_queued_input()
        {
            return false;
        }
        if self.mutation_shortcut_block_reason().is_some() {
            self.set_mutation_shortcut_blocked_status();
            return false;
        }
        if self.history_restore_pending_for(id.as_str()) {
            self.set_restore_transition_blocked_status();
            return false;
        }
        let selected = self.selected_id.as_deref() == Some(&id);
        let accepted = if self.delete_requires_selected_flush(&id) {
            self.queue_delete_after_selected_flush(id.clone())
        } else {
            self.dispatch_delete_paste(id.clone())
        };
        // The delete can commit before the next frame. A later edit could
        // reach neither the deleted row nor its already staged Undo snapshot.
        if accepted && selected {
            self.begin_selected_delete_transition(id);
        }
        accepted
    }

    /// Dispatches a delete whose user intent and prerequisite saves were already accepted.
    fn dispatch_delete_paste(&mut self, id: String) -> bool {
        self.send_backend_cmd_or_status(
            CoreCmd::DeletePaste { id },
            "Delete failed: backend unavailable.",
        )
    }

    /// Asks for confirmation on the currently loaded paste.
    pub(super) fn request_selected_delete(&mut self) {
        if self.mutation_shortcut_block_reason().is_some() {
            self.set_mutation_shortcut_blocked_status();
        } else if self.selected_paste_loaded() {
            self.confirmation = Some((self.active_buffer_epoch, DraftAction::Delete));
        }
    }

    /// Deletes the currently selected paste after confirmation.
    pub(super) fn delete_selected(&mut self) {
        if let Some(id) = self.selected_id.clone() {
            let _sent = self.send_delete_paste(id);
        }
    }

    fn delete_requires_selected_flush(&self, id: &str) -> bool {
        self.selected_id.as_deref() == Some(id)
            && (self.save_status != SaveStatus::Saved
                || self.save_in_flight
                || self.metadata_dirty
                || self.metadata_save_in_flight)
    }

    fn queue_delete_after_selected_flush(&mut self, id: String) -> bool {
        self.pending_delete_id = Some(id.clone());
        if !self.dispatch_deferred_saves() {
            self.pending_delete_id = None;
            let _ = self.take_selected_delete_transition(&id, SelectedDeleteOutcome::Delete);
            self.notify(
                "Delete canceled because current paste could not be saved.",
                None,
            );
            return false;
        }

        self.set_status("Saving current paste before deleting...");
        true
    }

    /// Clears any selected-paste delete waiting on content or metadata saves.
    pub(super) fn cancel_pending_delete(&mut self) {
        self.pending_delete_id = None;
    }

    /// Continues a queued selected-paste delete after save state settles.
    pub(super) fn maybe_continue_pending_delete(&mut self) {
        let Some(paste_id) = self.pending_delete_id.clone() else {
            return;
        };
        // Destructive selected-paste delete only crosses into the backend once
        // every GUI-owned selected-paste buffer has been persisted.
        if self.selected_id.as_deref() != Some(paste_id.as_str()) {
            self.pending_delete_id = None;
            let _ = self.take_selected_delete_transition(&paste_id, SelectedDeleteOutcome::Delete);
            self.notify("Delete canceled because the selected paste changed.", None);
            return;
        }
        if self.delete_requires_selected_flush(paste_id.as_str()) {
            if (self.save_status == SaveStatus::Dirty && !self.save_in_flight)
                || (self.metadata_dirty && !self.metadata_save_in_flight)
            {
                let _ = self.queue_delete_after_selected_flush(paste_id);
            }
            return;
        }
        self.pending_delete_id = None;
        if !self.dispatch_delete_paste(paste_id.clone()) {
            let _ = self.take_selected_delete_transition(&paste_id, SelectedDeleteOutcome::Delete);
        }
    }
}
