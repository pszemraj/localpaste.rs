//! Version-history and diff modal state/helpers for the editor panel.

use super::ui::diff_modal::InlineDiffPreview;
use super::{editor::EditorLineIndex, LocalPasteApp, SaveStatus, SEARCH_DEBOUNCE};
use crate::backend::{CoreCmd, CoreEvent, PasteSummary};
use eframe::egui;
use localpaste_core::models::paste::{Paste, RestoreDraft, VersionMeta, VersionSnapshot};
use std::time::Instant;

mod cache;

use cache::{ActiveSnapshotCacheKey, DiffPreviewCacheKey, HistoryPreviewCacheKey};

const MAX_DIFF_CANDIDATES: usize = 40;
const RESTORE_TRANSITION_BLOCKED_STATUS: &str =
    "Restore in progress. The editor is temporarily read-only.";
const VERSION_OVERLAY_MUTATION_BLOCKED_STATUS: &str =
    "Close History or Diff to create, edit, or delete pastes.";
const VERSION_OVERLAY_SELECTION_BLOCKED_STATUS: &str = "Close History or Diff to switch pastes.";
const VERSION_OVERLAY_REENTRY_BLOCKED_STATUS: &str =
    "Close History or Diff before opening another one.";

/// UI state for detached diff/history modals.
#[derive(Debug, Clone, Default)]
pub(crate) struct VersionUiState {
    pub(super) history_modal_open: bool,
    pub(super) history_versions: Vec<VersionMeta>,
    pub(super) history_selected_index: usize, // 0 = current working copy
    pub(super) history_snapshot: Option<VersionSnapshot>,
    pub(super) history_loading_snapshot_id: Option<u64>,
    pub(super) history_restore_confirm_open: bool,
    pub(super) history_restore_confirm_target: Option<u64>,
    pub(super) history_restore_in_flight_paste_id: Option<String>,
    active_snapshot_cache_key: Option<ActiveSnapshotCacheKey>,
    pub(super) active_snapshot_cache_text: String,
    pub(super) active_snapshot_preview_lines: EditorLineIndex,
    history_preview_cache_key: Option<HistoryPreviewCacheKey>,
    pub(super) history_preview_text: String,
    pub(super) history_preview_lines: EditorLineIndex,
    pub(super) diff_modal_open: bool,
    pub(super) diff_query: String,
    /// One-shot query focus request, retained until the diff window is rendered.
    pub(super) diff_query_focus_requested: bool,
    pub(super) diff_target_id: Option<String>,
    pub(super) diff_target_paste: Option<Paste>,
    pub(super) diff_loading_target: bool,
    diff_preview_cache_key: Option<DiffPreviewCacheKey>,
    diff_preview_pending_request_id: Option<u64>,
    diff_preview_request_seq: u64,
    pub(super) diff_preview: Option<InlineDiffPreview>,
}

impl VersionUiState {
    /// Clears any open restore-confirm dialog state and captured target version id.
    pub(super) fn clear_history_restore_confirm(&mut self) {
        self.history_restore_confirm_open = false;
        self.history_restore_confirm_target = None;
    }

    fn clear_history_snapshot_state(&mut self) {
        self.history_snapshot = None;
        self.history_loading_snapshot_id = None;
        self.clear_history_preview_cache();
    }

    fn begin_history_restore_for(&mut self, paste_id: String) {
        self.history_restore_in_flight_paste_id = Some(paste_id);
    }

    fn clear_history_restore_transition(&mut self) {
        self.history_restore_in_flight_paste_id = None;
    }

    fn history_restore_in_flight(&self) -> bool {
        self.history_restore_in_flight_paste_id.is_some()
    }

    fn history_restore_in_flight_for(&self, paste_id: Option<&str>) -> bool {
        paste_id.is_some() && self.history_restore_in_flight_paste_id.as_deref() == paste_id
    }

    /// Clears history-list and snapshot selection state.
    pub(super) fn clear_history_selection(&mut self) {
        self.history_versions.clear();
        self.history_selected_index = 0;
        self.clear_history_snapshot_state();
        self.clear_history_restore_confirm();
        // Preserve the restore fence here. Ordinary modal teardown and selection changes
        // must not drop a pending restore before its own backend ack/error arrives.
    }

    /// Clears only the loaded diff target and cached preview state.
    pub(super) fn clear_diff_target_state(&mut self) {
        self.diff_target_id = None;
        self.diff_target_paste = None;
        self.diff_loading_target = false;
        self.clear_diff_preview_cache();
    }

    /// Clears diff-target selection state.
    pub(super) fn clear_diff_selection(&mut self) {
        self.diff_query.clear();
        self.diff_query_focus_requested = false;
        self.clear_diff_target_state();
    }

    fn clear_all(&mut self) {
        self.history_modal_open = false;
        self.diff_modal_open = false;
        self.clear_history_selection();
        self.clear_diff_selection();
        self.clear_active_snapshot_cache();
    }
}

impl LocalPasteApp {
    fn ensure_selected_paste_for_version_modal(&mut self) -> bool {
        if self.selected_id.is_some() {
            return true;
        }
        self.notify("Nothing selected.");
        false
    }

    fn begin_version_overlay(&mut self) -> bool {
        if self.picker_delete_transition_active() {
            self.set_picker_delete_transition_blocked_status();
            return false;
        }
        if !self.ensure_selected_paste_for_version_modal() {
            return false;
        }
        if self.restore_transition_active() {
            self.notify(RESTORE_TRANSITION_BLOCKED_STATUS);
            return false;
        }
        if self.version_overlay_open() {
            self.notify(VERSION_OVERLAY_REENTRY_BLOCKED_STATUS);
            return false;
        }
        self.clear_pending_selection_request();
        // Toolbar and palette actions share the same ownership transfer.
        self.command_palette_open = false;
        self.close_paste_picker();
        self.shortcut_help_open = false;
        self.shortcut_help_focus_requested = false;
        self.discovery_return_focus = None;
        true
    }

    /// Clears all version/diff modal state.
    pub(super) fn clear_version_view_state(&mut self) {
        self.version_ui.clear_all();
    }

    /// Returns whether editor keyboard shortcuts should be fenced this frame.
    ///
    /// Detached version dialogs own keyboard interaction while open, and restore
    /// transitions are stricter still because they temporarily make the editor
    /// read-only.
    ///
    /// # Returns
    /// `true` when modal ownership or restore fencing must block editor shortcuts.
    pub(super) fn editor_shortcuts_blocked(&self) -> bool {
        self.restore_transition_active() || self.keyboard_overlay_open()
    }

    /// Reconciles deferred selection and visible selection after version ownership ends.
    ///
    /// While History/Diff owns the workflow, selection stays pinned even if
    /// sidebar projections refresh underneath it. Once ownership is released, the
    /// main view must first apply any deferred selection switch and then restore
    /// its normal visible-selection invariant.
    pub(super) fn on_version_overlay_closed(&mut self) {
        if self.version_overlay_open() || self.restore_transition_active() {
            return;
        }
        // A History duplicate queued while the overlay was open has not yet
        // dispatched the outgoing draft's content and metadata saves.
        if let Some(id) = self.pending_selection_id.clone() {
            self.select_paste(id);
        }
        self.ensure_selection_after_list_update();
    }

    /// Closes the detached diff modal and restores main-view selection invariants.
    pub(super) fn close_diff_modal(&mut self) {
        let was_open = self.version_ui.diff_modal_open;
        self.version_ui.diff_modal_open = false;
        self.version_ui.clear_diff_selection();
        if was_open {
            self.on_version_overlay_closed();
        }
    }

    /// Closes the detached history modal and restores main-view selection invariants.
    pub(super) fn close_history_modal(&mut self) {
        let was_open =
            self.version_ui.history_modal_open || self.version_ui.history_restore_confirm_open;
        self.version_ui.history_modal_open = false;
        self.version_ui.clear_history_restore_confirm();
        self.version_ui.clear_history_snapshot_state();
        self.version_ui.history_selected_index = 0;
        if was_open {
            self.on_version_overlay_closed();
        }
    }

    /// Returns metadata for the currently selected historical entry.
    ///
    /// # Returns
    /// `Some(meta)` when a stored snapshot row is selected, otherwise `None`.
    pub(super) fn selected_history_meta(&self) -> Option<&VersionMeta> {
        let index = self.version_ui.history_selected_index;
        if index == 0 {
            return None;
        }
        self.version_ui
            .history_versions
            .get(index.saturating_sub(1))
    }

    /// Updates the selected history row and triggers snapshot load when needed.
    pub(super) fn set_history_selected_index(&mut self, index: usize) {
        let max_index = self.version_ui.history_versions.len();
        let next_index = index.min(max_index);
        self.version_ui.history_selected_index = next_index;
        self.version_ui.clear_history_snapshot_state();
        if let Some(meta) = self.selected_history_meta() {
            self.request_version_snapshot(meta.version_id_ms);
        }
    }

    /// Opens the history modal for the currently selected paste.
    pub(super) fn open_history_modal(&mut self) {
        if !self.begin_version_overlay() {
            return;
        }
        self.version_ui.history_modal_open = true;
        self.version_ui.clear_history_selection();
        self.request_versions_for_selected();
    }

    /// Opens the diff modal for the currently selected paste.
    pub(super) fn open_diff_modal(&mut self) {
        if !self.begin_version_overlay() {
            return;
        }
        self.version_ui.diff_modal_open = true;
        self.version_ui.clear_diff_selection();
        self.version_ui.diff_query_focus_requested = true;
    }

    /// Requests version metadata rows for the currently selected paste.
    pub(super) fn request_versions_for_selected(&mut self) {
        let Some(id) = self.selected_id.clone() else {
            self.version_ui.clear_history_selection();
            return;
        };
        if !self.dispatch_backend_cmd(CoreCmd::ListPasteVersions {
            id,
            limit: self.version_history_limit,
        }) {
            self.notify("List versions failed: backend unavailable.");
        }
    }

    fn request_version_snapshot(&mut self, version_id_ms: u64) {
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        self.version_ui.history_loading_snapshot_id = Some(version_id_ms);
        if !self.dispatch_backend_cmd(CoreCmd::GetPasteVersion { id, version_id_ms }) {
            self.version_ui.clear_history_snapshot_state();
            self.notify("Load version failed: backend unavailable.");
        }
    }

    /// Requests backend duplication for the selected historical snapshot.
    pub(super) fn duplicate_selected_history_version(&mut self) {
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        let Some(meta) = self.selected_history_meta() else {
            return;
        };
        if !self.dispatch_backend_cmd(CoreCmd::DuplicatePasteVersion {
            id,
            version_id_ms: meta.version_id_ms,
            name: None,
        }) {
            self.notify("Duplicate version failed: backend unavailable.");
            return;
        }
        self.set_status("Duplicating historical version...");
    }

    /// Returns whether a confirmed history restore is still awaiting its authoritative backend ack.
    ///
    /// # Returns
    /// `true` while the currently selected paste is still awaiting its own restore ack.
    pub(super) fn restore_transition_active(&self) -> bool {
        self.version_ui
            .history_restore_in_flight_for(self.selected_id.as_deref())
    }

    /// Returns whether `paste_id` is still awaiting a restore ack/error.
    ///
    /// # Returns
    /// `true` when restore is pending for that specific paste id.
    pub(super) fn history_restore_pending_for(&self, paste_id: &str) -> bool {
        self.version_ui
            .history_restore_in_flight_for(Some(paste_id))
    }

    /// Reports why persisting the current dirty draft should be blocked right now.
    ///
    /// Detached version windows stay read-only, but they must not strand existing
    /// dirty state. Only an authoritative restore transition fences save dispatch.
    ///
    /// # Returns
    /// `Some(reason)` only while a queued restore is still authoritative for the
    /// currently selected paste.
    pub(super) fn save_block_reason(&self) -> Option<&'static str> {
        if self.restore_transition_active() {
            Some(RESTORE_TRANSITION_BLOCKED_STATUS)
        } else {
            None
        }
    }

    /// Reports why selection transitions should be blocked right now.
    ///
    /// Detached version workflows own the current paste while they are open.
    /// Selection must not move underneath them, and queued restore transitions are
    /// stricter still because they also preserve the current paste lock.
    ///
    /// # Returns
    /// `Some(reason)` when selection must stay pinned to the current paste for
    /// an open version workflow or in-flight restore.
    pub(super) fn selection_transition_block_reason(&self) -> Option<&'static str> {
        if self.restore_transition_active() {
            Some(RESTORE_TRANSITION_BLOCKED_STATUS)
        } else if self.picker_delete_transition_active() {
            Some(super::delete_flow::PICKER_DELETE_TRANSITION_BLOCKED_STATUS)
        } else if self.version_overlay_open() {
            Some(VERSION_OVERLAY_SELECTION_BLOCKED_STATUS)
        } else {
            None
        }
    }

    /// Reports why a background mutating action should be blocked right now.
    ///
    /// Detached version windows block destructive workflow changes like create,
    /// delete, restore, and selection-changing shortcuts, but do not block save
    /// dispatch for already-dirty editor state.
    ///
    /// # Returns
    /// `Some(reason)` when destructive workflow changes should be fenced by a
    /// queued restore or an open detached version window.
    pub(super) fn mutation_shortcut_block_reason(&self) -> Option<&'static str> {
        if let Some(reason) = self.save_block_reason() {
            Some(reason)
        } else if self.picker_delete_transition_active() {
            Some(super::delete_flow::PICKER_DELETE_TRANSITION_BLOCKED_STATUS)
        } else if self.version_overlay_open() {
            Some(VERSION_OVERLAY_MUTATION_BLOCKED_STATUS)
        } else {
            None
        }
    }

    /// Explain why the restore button is temporarily disabled.
    ///
    /// # Returns
    /// A reason until outstanding writes have settled.
    pub(super) fn restore_block_reason(&self) -> Option<&'static str> {
        if self.version_ui.history_restore_in_flight() {
            return Some(RESTORE_TRANSITION_BLOCKED_STATUS);
        }
        if self.save_in_flight
            || self.save_status == SaveStatus::Saving
            || self.metadata_save_in_flight
        {
            return Some("Wait for the current save to finish before restoring.");
        }
        None
    }

    /// Reports the shared read-only status used while restore temporarily fences mutations.
    pub(super) fn set_restore_transition_blocked_status(&mut self) {
        self.set_blocked_status(RESTORE_TRANSITION_BLOCKED_STATUS);
    }

    fn set_blocked_status(&mut self, reason: &'static str) {
        if self.status.as_ref().map(|status| status.text.as_str()) != Some(reason) {
            self.notify(reason);
        }
    }

    /// Reports the shared status used when save dispatch is fenced.
    pub(super) fn set_save_blocked_status(&mut self) {
        if let Some(reason) = self.save_block_reason() {
            self.set_blocked_status(reason);
        }
    }

    /// Reports the shared status used when detached version windows fence background mutations.
    pub(super) fn set_mutation_shortcut_blocked_status(&mut self) {
        let Some(reason) = self.mutation_shortcut_block_reason() else {
            return;
        };
        self.set_blocked_status(reason);
    }

    /// Reports the shared status used when a version workflow pins selection.
    pub(super) fn set_selection_transition_blocked_status(&mut self) {
        let Some(reason) = self.selection_transition_block_reason() else {
            return;
        };
        self.set_blocked_status(reason);
    }

    /// Captures the currently selected history row as the immutable restore-confirm target.
    pub(super) fn open_history_restore_confirm(&mut self) {
        // Restore confirmation must bind to immutable intent, not live selection.
        let target = self.selected_history_meta().map(|meta| meta.version_id_ms);
        self.version_ui.history_restore_confirm_target = target;
        self.version_ui.history_restore_confirm_open = target.is_some();
    }

    /// Submit the confirmed version and working copy together. Keep the draft
    /// untouched until the transaction succeeds.
    pub(super) fn restore_selected_history_version(&mut self) {
        if let Some(reason) = self.restore_block_reason() {
            self.notify(reason);
            return;
        }
        let (Some(id), Some(version_id_ms)) = (
            self.selected_id.clone(),
            self.version_ui.history_restore_confirm_target,
        ) else {
            return;
        };
        let draft =
            (self.save_status == SaveStatus::Dirty || self.metadata_dirty).then(|| RestoreDraft {
                content: self.draft_for_storage().to_string(),
                language: self.edit_language.clone(),
                language_is_manual: self.edit_language_is_manual,
                name: self.metadata_dirty.then(|| self.edit_name.clone()),
                tags: self.edited_tags(),
            });
        if !self.dispatch_backend_cmd(CoreCmd::RestoreVersion {
            id: id.clone(),
            version_id_ms,
            draft,
        }) {
            self.notify("Restore failed: backend unavailable.");
            return;
        }
        self.version_ui.begin_history_restore_for(id);
        self.version_ui.clear_history_restore_confirm();
        self.set_status("Restoring selected version...");
    }

    /// Side-loads a paste for diff comparison without changing active selection.
    pub(super) fn request_diff_target(&mut self, id: String) {
        self.version_ui.diff_target_id = Some(id.clone());
        self.version_ui.diff_target_paste = None;
        self.version_ui.diff_loading_target = true;
        self.version_ui.clear_diff_preview_cache();
        if !self.dispatch_backend_cmd(CoreCmd::GetDiffTargetPaste { id }) {
            self.version_ui.clear_diff_target_state();
            self.notify("Diff load failed: backend unavailable.");
        }
    }

    fn is_active_history_snapshot_request(&self, paste_id: &str, version_id_ms: u64) -> bool {
        self.selected_id.as_deref() == Some(paste_id)
            && self.version_ui.history_loading_snapshot_id == Some(version_id_ms)
    }

    fn is_active_diff_target_request(&self, paste_id: &str) -> bool {
        self.version_ui.diff_target_id.as_deref() == Some(paste_id)
    }

    fn maybe_capture_diff_target_from_loaded_paste(&mut self, paste: &Paste) {
        if self.version_ui.diff_target_id.as_deref() == Some(paste.id.as_str()) {
            self.version_ui.diff_target_paste = Some(paste.clone());
            self.version_ui.diff_loading_target = false;
            self.version_ui.clear_diff_preview_cache();
        }
    }

    /// Returns filtered paste candidates for diff target picking.
    ///
    /// # Returns
    /// Up to 40 matching paste summaries excluding the currently selected paste.
    pub(super) fn diff_candidates(&self) -> Vec<PasteSummary> {
        let query = self.version_ui.diff_query.trim().to_ascii_lowercase();
        self.all_pastes
            .iter()
            .filter(|item| Some(item.id.as_str()) != self.selected_id.as_deref())
            .filter(|item| {
                if query.is_empty() {
                    return true;
                }
                item.name.to_ascii_lowercase().contains(query.as_str())
                    || item.id.to_ascii_lowercase().contains(query.as_str())
                    || item
                        .language
                        .as_deref()
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .contains(query.as_str())
                    || item
                        .tags
                        .iter()
                        .any(|tag| tag.to_ascii_lowercase().contains(query.as_str()))
            })
            .take(MAX_DIFF_CANDIDATES)
            .cloned()
            .collect()
    }

    /// Applies version/diff backend events to detached modal state.
    pub(super) fn on_version_event(&mut self, event: &CoreEvent) {
        match event {
            CoreEvent::DiffTargetLoaded { paste } => {
                self.maybe_capture_diff_target_from_loaded_paste(paste);
            }
            CoreEvent::PasteSaved { paste }
                if self.version_ui.history_modal_open
                    && self.selected_id.as_deref() == Some(paste.id.as_str()) =>
            {
                self.request_versions_for_selected();
            }
            CoreEvent::PasteVersionsLoaded { id, items } => {
                if self.selected_id.as_deref() != Some(id.as_str()) {
                    return;
                }
                let selected_version_id =
                    self.selected_history_meta().map(|meta| meta.version_id_ms);
                self.version_ui.history_versions = items.clone();
                if let Some(target) = self.version_ui.history_restore_confirm_target {
                    let target_still_available = self
                        .version_ui
                        .history_versions
                        .iter()
                        .any(|meta| meta.version_id_ms == target);
                    if !target_still_available {
                        self.version_ui.clear_history_restore_confirm();
                    }
                }
                match selected_version_id {
                    Some(version_id_ms) => {
                        if let Some(index) = self
                            .version_ui
                            .history_versions
                            .iter()
                            .position(|meta| meta.version_id_ms == version_id_ms)
                        {
                            self.version_ui.history_selected_index = index.saturating_add(1);
                            // A refresh should restore the selected historical snapshot after a
                            // prior load failure, not leave the modal on a dead row.
                            if self.version_ui.history_snapshot.is_none()
                                && self.version_ui.history_loading_snapshot_id.is_none()
                            {
                                self.request_version_snapshot(version_id_ms);
                            }
                        } else {
                            self.version_ui.history_selected_index = 0;
                            self.version_ui.clear_history_snapshot_state();
                        }
                    }
                    None => {
                        self.version_ui.history_selected_index = 0;
                        self.version_ui.clear_history_snapshot_state();
                    }
                }
            }
            CoreEvent::PasteVersionLoaded { snapshot } => {
                if self.selected_id.as_deref() != Some(snapshot.paste_id.as_str()) {
                    return;
                }
                let Some(meta) = self.selected_history_meta() else {
                    return;
                };
                if snapshot.version_id_ms != meta.version_id_ms {
                    return;
                }
                self.version_ui.history_snapshot = Some(snapshot.clone());
                self.version_ui.history_loading_snapshot_id = None;
            }
            CoreEvent::PasteVersionLoadFailed {
                paste_id,
                version_id_ms,
                message,
            } => {
                if !self.is_active_history_snapshot_request(paste_id.as_str(), *version_id_ms) {
                    return;
                }
                self.version_ui.clear_history_snapshot_state();
                self.notify(message.clone());
            }
            CoreEvent::PasteVersionRestored { paste } => {
                let paste_id = paste.id.clone();
                if !self.history_restore_pending_for(&paste_id) {
                    return;
                }
                self.version_ui.clear_history_restore_transition();
                self.upsert_cached_paste_summary(paste);
                if !self.search_query.trim().is_empty() {
                    // Restore can change search inclusion/ranking (content/language/updated_at),
                    // so force a fresh backend search even when query text is unchanged.
                    self.search_last_sent.clear();
                    self.search_last_input_at = Some(Instant::now() - SEARCH_DEBOUNCE);
                } else {
                    // Restore mutates metadata that drives smart collections and language
                    // filters, so the visible sidebar projection must be recomputed
                    // immediately even when no text search is active.
                    self.recompute_visible_pastes();
                }
                if self.selected_id.as_deref() == Some(paste_id.as_str()) {
                    // Restore is authoritative: replace any local unsaved/editor state
                    // with the canonical backend row that restore produced.
                    self.select_loaded_paste(paste.clone());
                    self.close_history_modal();
                    self.ensure_selection_after_list_update();
                    self.set_status("Restored the selected version.");
                }
            }
            CoreEvent::DiffTargetLoadFailed { id, message } => {
                if !self.is_active_diff_target_request(id.as_str()) {
                    return;
                }
                self.version_ui.clear_diff_target_state();
                self.notify(message.clone());
            }
            CoreEvent::PasteMissing { id } if self.is_active_diff_target_request(id) => {
                self.version_ui.clear_diff_target_state();
            }
            CoreEvent::PasteVersionRestoreFailed { id, message }
                if self.history_restore_pending_for(id) =>
            {
                self.version_ui.clear_history_restore_transition();
                self.deferred_close_started_at = None;
                self.notify(message.clone());
            }
            _ => {}
        }
    }

    /// Renders detached history and diff modal dialogs.
    pub(super) fn render_version_dialogs(&mut self, ctx: &egui::Context) {
        if self.shortcut_help_open {
            return;
        }
        self.render_history_modal(ctx);
        self.render_diff_modal(ctx);
    }
}
