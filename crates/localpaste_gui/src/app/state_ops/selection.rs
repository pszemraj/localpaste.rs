//! Selection switching, deferral behind pending saves, and edit-lock handoff.

use super::*;
use crate::app::EditorInputBatch;

const LOCK_FAILED: &str = "Lock acquire failed; close and reopen the paste.";

impl LocalPasteApp {
    /// Creates a new empty paste.
    pub(in crate::app) fn create_new_paste(&mut self) {
        self.create_new_paste_with_content(String::new());
    }

    /// Creates a new paste pre-populated with `content`.
    pub(in crate::app) fn create_new_paste_with_content(&mut self, content: String) {
        if self.block_discarding_queued_input() {
            return;
        }
        if self.mutation_shortcut_block_reason().is_some() {
            self.set_mutation_shortcut_blocked_status();
            return;
        }
        if let Some(target) = self.request_creation(content) {
            self.clear_pending_selection_request();
            self.pending_editor_open = Some(PendingEditorOpen::new(target, Vec::new()));
        }
    }

    /// # Returns
    /// The pending creation and its recovery copy only if the worker accepted the command.
    fn request_creation(&mut self, content: String) -> Option<EditorOpenTarget> {
        self.create_request_id = self.create_request_id.wrapping_add(1);
        let request_id = self.create_request_id;
        self.send_backend_cmd_or_status(
            CoreCmd::CreatePaste {
                request_id,
                content: content.clone(),
            },
            "Create failed: backend unavailable.",
        )
        .then_some(EditorOpenTarget::Creating {
            request_id,
            content,
        })
    }

    /// Keep a failed New request separate from the currently open draft. Retrying
    /// with an empty destination lets the user shorten an oversized clipboard body.
    ///
    /// # Arguments
    /// - `request_id`: Worker request that failed, possibly superseded by a later New.
    /// - `content`: Original body returned by the worker.
    /// - `message`: Failure to show alongside the retry instructions.
    pub(super) fn handle_failed_creation(
        &mut self,
        request_id: u64,
        content: String,
        message: String,
    ) {
        if let Some(opening) = self
            .pending_editor_open
            .as_mut()
            .filter(|opening| opening.awaits_creation(request_id))
        {
            if !content.is_empty() {
                opening
                    .input_batches
                    .push_front(EditorInputBatch::Native(vec![egui::Event::Paste(content)]));
            }
            // A blank New can fail before the first keystroke. Keep ownership
            // so that typing cannot replace the outgoing editor's selection.
            opening.target = EditorOpenTarget::FailedCreation;
            opening.phase = EditorOpenPhase::TargetUnavailable;
            if !opening.input_batches.is_empty() {
                self.deferred_close_started_at = None;
            }
        }
        self.notify(message, None);
    }

    /// Show a created or restored row in the current projection, rerunning active searches.
    fn publish_paste(&mut self, paste: &Paste) {
        self.upsert_cached_paste_summary(paste);
        if self.search_query.trim().is_empty() {
            self.recompute_visible_pastes();
        } else {
            self.search_last_sent.clear();
            self.search_last_input_at = Some(Instant::now() - SEARCH_DEBOUNCE);
        }
    }

    /// Publish Undo without taking selection from a deferred switch or an outstanding load.
    ///
    /// # Arguments
    /// - `paste`: Restored record returned by the backend.
    /// - `undo_token`: Identifies the matching in-flight restore and its notification.
    pub(super) fn apply_restored_paste(&mut self, paste: Paste, undo_token: &str) {
        self.pending_undo_restore_tokens.remove(undo_token);
        self.remove_undo_toast(undo_token);
        self.publish_paste(&paste);
        // A sidebar click does not create a PendingEditorOpen. It still owns
        // selection both before the outgoing save and while its body loads.
        if self.pending_editor_open.is_none()
            && self.pending_selection_id.is_none()
            && (self.selected_id.is_none() || self.selected_paste.is_some())
        {
            if self.selection_transition_block_reason().is_some() {
                self.queue_pending_selection(paste.id);
            } else if !self.select_paste(paste.id) {
                self.request_refresh();
                return;
            }
        }
        self.set_status("Restored deleted paste.");
        self.request_refresh();
    }

    /// Keep accepted input for a creation or append through an outgoing save failure.
    ///
    /// # Arguments
    /// - `message`: The failure reported by the backend.
    pub(super) fn handle_failed_switch_save(&mut self, message: String) {
        self.deferred_close_started_at = None;
        if let Some(opening) = self.pending_editor_open.as_mut() {
            if matches!(opening.phase, EditorOpenPhase::Ready(_)) {
                // A replayed Save failed in the loaded target. Later input still belongs there.
                self.notify(message, None);
                return;
            }
            match &opening.target {
                EditorOpenTarget::Creating { .. } | EditorOpenTarget::FailedCreation => {
                    // Creation will initiate its own switch when the row arrives.
                    self.notify(message, None);
                    return;
                }
                EditorOpenTarget::Created(_) | EditorOpenTarget::Append(_) => {
                    if opening.phase == EditorOpenPhase::Opening {
                        opening.phase = EditorOpenPhase::SaveFailed;
                    }
                    // Wait for another edit or explicit Save before retrying.
                    self.last_edit_at = None;
                    self.notify(
                        format!(
                            "{}. Click to edit this draft. Save to resume queued input or Escape to cancel.",
                            message.trim_end_matches('.')
                        ),
                        None,
                    );
                    return;
                }
                _ => {}
            }
        }
        self.clear_pending_selection_request();
        self.notify(message, None);
    }

    /// # Returns
    /// True while New owns the next editor, including a failed request awaiting retry.
    pub(in crate::app) fn creating_editor(&self) -> bool {
        self.pending_editor_open
            .as_ref()
            .is_some_and(|open| open.id().is_none())
    }

    /// # Returns
    /// True only while a creation reply is outstanding.
    pub(in crate::app) fn creation_in_flight(&self) -> bool {
        self.pending_editor_open
            .as_ref()
            .is_some_and(|open| matches!(open.target, EditorOpenTarget::Creating { .. }))
    }

    /// Publish every created row, but only open the one that owns editor input.
    ///
    /// # Arguments
    /// - `paste`: Canonical row returned by the worker.
    /// - `request_id`: Editor creation request, or `None` for a History duplicate.
    pub(super) fn apply_created_paste(&mut self, paste: Paste, request_id: Option<u64>) {
        let paste_id = paste.id.clone();
        let search_active = !self.search_query.trim().is_empty();
        self.publish_paste(&paste);
        // Older requests still created real rows, but only the current
        // request may take focus or receive the retained input.
        if let Some(request_id) = request_id {
            let Some(opening) = &mut self.pending_editor_open else {
                return;
            };
            if !opening.awaits_creation(request_id) {
                return;
            }
            opening.target = EditorOpenTarget::Created(paste_id.clone());
        } else {
            // A History duplicate can finish after another open was accepted.
            if self.pending_editor_open.is_some() || self.restore_transition_active() {
                return;
            }
            self.pending_editor_open = Some(PendingEditorOpen::new(
                EditorOpenTarget::Created(paste_id.clone()),
                Vec::new(),
            ));
        }
        let paste_listed = !search_active && self.pastes.iter().any(|item| item.id == paste_id);
        if self.selection_transition_block_reason().is_some() {
            self.queue_pending_selection(paste_id.clone());
            if !paste_listed {
                self.pin_queued_selection(paste_id);
            }
            self.notify("Created a copy. Close History or Diff to open it.", None);
            return;
        }
        // The API can edit the new row between its commit and this reply.
        // As for any other switch, read the body only after taking the edit lock.
        if !self.select_paste(paste_id.clone()) {
            // The creation reply can outlive the worker needed for the outgoing save.
            self.recover_queued_editor_input();
            return;
        }
        if self.pending_selection_id.is_some() {
            if !paste_listed {
                self.pin_queued_selection(paste_id);
            }
            return;
        }
        self.picker_selection_pin = (!paste_listed).then_some(paste_id);
        self.set_status(if paste_listed {
            "Created new paste."
        } else if search_active {
            "Created new paste; refreshing search results."
        } else {
            "Created new paste; current filters hide it in the sidebar."
        });
    }

    /// Selects a paste by id, deferring selection when unsaved edits must be flushed first.
    /// # Returns
    /// `true` when selection was applied or successfully deferred, otherwise `false`.
    pub(in crate::app) fn select_paste(&mut self, id: String) -> bool {
        if self.selected_delete_transition_active() {
            self.set_selected_delete_transition_blocked_status();
            return false;
        }
        // Detached version workflows own the current subject paste; switching away would
        // invalidate the open modal context and, during restore, release the held lock too early.
        if self.selection_transition_block_reason().is_some() {
            self.set_selection_transition_blocked_status();
            return false;
        }
        if self.pending_selection_id.as_deref() != Some(&id) && self.block_discarding_queued_input()
        {
            return false;
        }
        if self.selected_id.as_deref() == Some(id.as_str()) {
            self.picker_selection_pin = None;
            self.clear_pending_selection_request();
            return true;
        }
        let needs_save = self.save_status == SaveStatus::Dirty || self.metadata_dirty;
        let save_in_progress = self.save_in_flight
            || self.metadata_save_in_flight
            || self.save_status == SaveStatus::Saving;
        if !needs_save && !save_in_progress {
            return self.apply_selection_now(id);
        }
        if needs_save && !self.dispatch_deferred_saves() {
            return false;
        }
        self.queue_pending_selection(id);
        self.resume_failed_switch();
        self.cancel_pending_delete();
        self.set_status("Saving current paste before switching...");
        true
    }

    /// Queues `id` as the selection to apply once saves and workflow fences clear,
    /// dropping editor context that belongs to a different target.
    pub(super) fn queue_pending_selection(&mut self, id: String) {
        if self.pending_picker_selection_pin.as_deref() != Some(id.as_str()) {
            self.pending_picker_selection_pin = None;
        }
        if self
            .pending_editor_open
            .as_ref()
            .is_some_and(|opening| opening.id() != Some(id.as_str()))
        {
            self.pending_editor_open = None;
        }
        if self.pending_selection_id.as_deref() == Some(id.as_str()) {
            return;
        }
        self.pending_selection_id = Some(id);
    }

    /// Pins a queued switch to `id`, a paste the sidebar does not list.
    ///
    /// The loaded paste stays pinned until the switch applies and transfers the
    /// pin to `id`, so list refreshes and search replies replace neither.
    pub(super) fn pin_queued_selection(&mut self, id: String) {
        self.pending_picker_selection_pin = Some(id);
        self.picker_selection_pin = self.selected_id.clone();
    }

    /// Cancels any queued selection switch that has not been applied yet.
    pub(in crate::app) fn clear_pending_selection_request(&mut self) {
        self.pending_selection_id = None;
        self.pending_editor_open = None;
        self.pending_picker_selection_pin = None;
    }

    /// Applies a fully loaded paste into editor state and resets transient edit caches.
    pub(in crate::app) fn select_loaded_paste(&mut self, paste: Paste) {
        let id = paste.id.clone();
        if self.selected_id.as_deref() != Some(id.as_str()) {
            if !self.acquire_paste_lock(id.as_str()) {
                self.pending_editor_open = None;
                self.notify(LOCK_FAILED, None);
                return;
            }
            if let Some(prev) = self.selected_id.replace(id.clone()) {
                self.release_paste_lock(prev.as_str(), true);
            }
        }
        self.sync_editor_metadata(&paste, false);
        self.bump_active_buffer_epoch();
        self.reset_virtual_editor(paste.content.as_str());
        if let Some(index) = self
            .closed_histories
            .iter()
            .position(|(key, _, _)| key == &id)
        {
            // A CLI/API write can replace this body while its edit lock is released.
            if let Some((_, body, history)) = self.closed_histories.remove(index) {
                if paste.content == body {
                    self.virtual_editor_history = history;
                }
            }
        }
        self.clear_highlight_state();
        self.selected_paste = Some(paste);
        if !self.finish_editor_open() {
            self.prime_editor_find_from_sidebar_query();
        }
        self.save_status = SaveStatus::Saved;
        self.last_edit_at = None;
        self.metadata_edit_at = None;
        self.save_failed = false;
        self.save_in_flight = false;
        self.save_request_revision = None;
        self.metadata_save_in_flight = false;
        self.metadata_save_request = None;
        self.clear_version_view_state();
    }

    fn reset_selection_editor_state(&mut self) {
        if let Some(paste) = self.selected_paste.take() {
            let history = std::mem::take(&mut self.virtual_editor_history);
            if history.retained_bytes() > 0
                && self.virtual_editor_buffer.rope() == paste.content.as_str()
            {
                self.closed_histories
                    .push_back((paste.id, paste.content, history));
                while self.closed_histories.len() > 8
                    || self
                        .closed_histories
                        .iter()
                        .map(|(_, body, history)| body.len() + history.retained_bytes())
                        .sum::<usize>()
                        > 32 * 1024 * 1024
                {
                    self.closed_histories.pop_front();
                }
            }
        }
        self.edit_name.clear();
        self.edit_language = None;
        self.edit_language_is_manual = false;
        self.edit_tags.clear();
        self.metadata_dirty = false;
        self.metadata_save_in_flight = false;
        self.metadata_save_request = None;
        self.bump_active_buffer_epoch();
        self.reset_virtual_editor("");
        self.clear_highlight_state();
        self.save_status = SaveStatus::Saved;
        self.last_edit_at = None;
        self.metadata_edit_at = None;
        self.save_failed = false;
        self.save_in_flight = false;
        self.save_request_revision = None;
        self.clear_version_view_state();
    }

    /// Switches the selection to `id` and requests its body, transferring a matching pending pin.
    ///
    /// # Returns
    /// `true` when the load was dispatched or the editor open is waiting for a retry.
    pub(super) fn apply_selection_now(&mut self, id: String) -> bool {
        // Acquire target lock before releasing current selection lock so failed
        // switches never drop the currently editable paste unexpectedly.
        if !self.acquire_paste_lock(id.as_str()) {
            if let Some(opening) = self
                .pending_editor_open
                .as_mut()
                .filter(|opening| opening.id() == Some(id.as_str()))
            {
                self.deferred_close_started_at = None;
                // An API write can still own the target after the outgoing
                // save succeeds. Retry the locked read before replaying edits.
                if matches!(
                    opening.target,
                    EditorOpenTarget::Created(_) | EditorOpenTarget::Append(_)
                ) {
                    opening.phase = EditorOpenPhase::TargetUnavailable;
                    self.queue_pending_selection(id);
                    self.notify(
                        "Could not lock the target paste. Save to retry or Escape to discard queued input.",
                        None,
                    );
                    return true;
                }
                self.pending_editor_open = None;
            }
            if self.pending_picker_selection_pin.as_deref() == Some(id.as_str()) {
                self.pending_picker_selection_pin = None;
            }
            self.notify(LOCK_FAILED, None);
            return false;
        }
        self.cancel_pending_delete();
        self.pending_selection_id = None;
        if self.pending_picker_selection_pin.take().as_deref() == Some(id.as_str()) {
            self.picker_selection_pin = Some(id.clone());
        } else {
            self.picker_selection_pin = None;
        }
        if let Some(opening) = &mut self.pending_editor_open {
            if opening.id() == Some(id.as_str()) {
                opening.phase = EditorOpenPhase::Opening;
            } else {
                self.pending_editor_open = None;
            }
        }
        if let Some(prev) = self.selected_id.replace(id.clone()) {
            self.release_paste_lock(prev.as_str(), true);
        }
        self.reset_selection_editor_state();
        if !self.dispatch_backend_cmd(CoreCmd::GetPaste {
            id,
            selection_epoch: self.active_buffer_epoch,
        }) {
            // A buffered create or save can reach this point before the event
            // channel reports disconnection. Clearing selection drops the queue.
            self.recover_queued_editor_input();
            self.deferred_close_started_at = None;
            self.clear_selection();
            self.notify("Get paste failed: backend unavailable.", None);
            return false;
        }
        true
    }

    /// Explicit Save or reselection gives the queued editor ownership of subsequent typing.
    pub(in crate::app) fn resume_failed_switch(&mut self) {
        if self
            .pending_editor_open
            .as_ref()
            .is_some_and(|opening| opening.target == EditorOpenTarget::FailedCreation)
        {
            if let Some(target) = self.request_creation(String::new()) {
                if let Some(opening) = self.pending_editor_open.as_mut() {
                    opening.target = target;
                    opening.phase = EditorOpenPhase::Opening;
                }
            }
            return;
        }
        if let Some(opening) = self.pending_editor_open.as_mut() {
            if opening.waiting_for_retry() {
                opening.phase = EditorOpenPhase::Opening;
                self.try_apply_pending_selection();
            }
        }
    }

    /// Applies a queued selection switch once save and workflow fences have cleared.
    pub(in crate::app) fn try_apply_pending_selection(&mut self) {
        if self.pending_selection_id.is_none() || self.selection_transition_block_reason().is_some()
        {
            return;
        }
        if self.save_in_flight
            || self.metadata_save_in_flight
            || self
                .pending_editor_open
                .as_ref()
                .is_some_and(PendingEditorOpen::waiting_for_retry)
        {
            return;
        }
        if self.save_status == SaveStatus::Saving {
            return;
        }
        if self.save_status == SaveStatus::Dirty || self.metadata_dirty {
            // A newer draft may have been staged while the previous save ran.
            // In particular, metadata has no timer to send a follow-up save.
            if !self.dispatch_deferred_saves() {
                self.handle_failed_switch_save("Could not save before switching.".into());
            }
            return;
        }
        let Some(pending) = self.pending_selection_id.take() else {
            return;
        };
        let _ = self.apply_selection_now(pending);
    }

    /// Clears active/pending selection and releases any held paste lock.
    pub(in crate::app) fn clear_selection(&mut self) {
        self.picker_selection_pin = None;
        // Clearing a deleted or missing row is not a user cancellation of New.
        if !self.creating_editor() {
            self.clear_pending_selection_request();
        }
        self.cancel_pending_delete();
        if let Some(prev) = self.selected_id.take() {
            self.release_paste_lock(prev.as_str(), true);
        }
        self.reset_selection_editor_state();
    }

    /// Release a removed paste's pins and salvage edits for a vanished New or append target.
    pub(in crate::app) fn clear_picker_selection_context_for(&mut self, id: &str) {
        if self.pending_picker_selection_pin.as_deref() == Some(id) {
            self.pending_picker_selection_pin = None;
        }
        if self.picker_selection_pin.as_deref() == Some(id) {
            self.picker_selection_pin = None;
        }
        if let Some(opening) = self
            .pending_editor_open
            .as_ref()
            .filter(|opening| opening.id() == Some(id))
        {
            self.deferred_close_started_at = None;
            if matches!(opening.target, EditorOpenTarget::Picker { .. }) {
                self.pending_editor_open = None;
            } else {
                self.recover_queued_editor_input();
            }
        }
    }
}
