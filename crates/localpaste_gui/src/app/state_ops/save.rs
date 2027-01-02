//! Dispatch editor writes and reconcile acknowledged draft fields.

use super::*;
use crate::app::{ui::InputCombo, DraftWrite, PROPERTIES_NAME_INPUT_ID, TITLE_INPUT_ID};

impl LocalPasteApp {
    /// Capture the working copy at the time of Save. A rope clone shares
    /// unchanged text with the live buffer until either one is edited.
    ///
    /// # Arguments
    /// - `id`: Selected paste to update.
    /// - `body`: Include the current revision and its text.
    /// - `metadata`: Include the current editable fields.
    ///
    /// # Returns
    /// A body, metadata or combined write for this editor epoch.
    ///
    /// # Panics
    /// Debug builds reject a request with neither text nor metadata.
    pub(in crate::app) fn draft_write(
        &mut self,
        id: String,
        body: bool,
        metadata: bool,
    ) -> DraftWrite {
        if metadata {
            // Escape tracks the latest Save, even before the worker can accept
            // it. Dispatch must not invalidate a subsequent focus baseline.
            self.metadata_save_generation = self.metadata_save_generation.wrapping_add(1);
            return self.metadata_write(
                id,
                self.metadata_draft_snapshot(body),
                self.draft_title().map(str::to_owned),
                self.edited_tags(),
            );
        }
        debug_assert!(body);
        DraftWrite {
            epoch: self.active_buffer_epoch,
            command: CoreCmd::UpdatePasteVirtual {
                id,
                content: self.draft_for_storage(),
            },
            revision: Some(self.active_revision()),
            metadata: None,
        }
    }

    /// Build a metadata patch with the values its reply can acknowledge.
    fn metadata_write(
        &self,
        id: String,
        request: MetadataDraftSnapshot,
        name: Option<String>,
        tags: Option<Vec<String>>,
    ) -> DraftWrite {
        // Sending Auto on an unchanged language would clear a new detection
        // from an earlier content write. Only send a staged choice.
        let language_changed = self.language_change_pending();
        DraftWrite {
            epoch: self.active_buffer_epoch,
            command: CoreCmd::UpdatePasteMeta {
                id,
                content: request.includes_body.then(|| self.draft_for_storage()),
                name,
                language: request
                    .language
                    .clone()
                    .filter(|_| language_changed && request.language_is_manual),
                language_is_manual: language_changed.then_some(request.language_is_manual),
                folder_id: None,
                tags,
            },
            revision: request.includes_body.then(|| self.active_revision()),
            metadata: Some(request),
        }
    }

    /// Dispatch the captured request without acknowledging any later typing.
    ///
    /// # Arguments
    /// - `write`: Snapshot for the active editor.
    /// - `mode`: Action to identify if the worker is unavailable.
    pub(in crate::app) fn dispatch_draft_write(&mut self, write: DraftWrite, mode: &str) {
        if !self.dispatch_backend_cmd(write.command) {
            if write.revision.is_some() {
                self.save_status = SaveStatus::Dirty;
                self.save_request_revision = None;
                self.last_edit_at = None;
            }
            if let Some(sent) = write.metadata {
                if self.metadata_edit_at == sent.edit_at {
                    self.metadata_edit_at = None;
                }
                self.metadata_dirty = true;
                self.metadata_save_request = None;
            }
            self.save_failed = true;
            self.notify(format!("{mode} failed: backend unavailable."), None);
            return;
        }
        if let Some(revision) = write.revision {
            self.save_request_revision = Some(revision);
            self.save_in_flight = true;
            if revision == self.active_revision() {
                self.save_status = SaveStatus::Saving;
            }
        }
        if let Some(metadata) = write.metadata {
            self.metadata_save_in_flight = true;
            self.metadata_save_request = Some(metadata);
        }
    }

    fn dispatch_content_save(&mut self, id: String, mode: &str) {
        if self.queued_save.is_some() {
            return;
        }
        if self.language_and_body_changed() {
            self.save_metadata_now();
        } else {
            let write = self.draft_write(id, true, false);
            self.dispatch_draft_write(write, mode);
        }
    }

    /// Marks current editor content dirty and arms autosave timing.
    pub(in crate::app) fn mark_dirty(&mut self) {
        // Restore is authoritative once queued; the selected paste must stop accepting
        // local dirty-state transitions until the backend replies.
        if self.restore_transition_active() {
            return;
        }
        if self.selected_id.is_some() {
            self.save_status = SaveStatus::Dirty;
            self.last_edit_at = Some(Instant::now());
        }
    }

    /// Remaining waits for active edits, including zero for expired deadlines.
    fn autosave_waits(&self, now: Instant) -> impl Iterator<Item = Duration> + '_ {
        [
            self.last_edit_at
                .filter(|_| self.save_status == SaveStatus::Dirty),
            self.metadata_edit_at,
        ]
        .into_iter()
        .flatten()
        .map(move |edit| {
            self.autosave_delay
                .saturating_sub(now.saturating_duration_since(edit))
        })
    }

    /// Service a native event loop wake even when the compositor withheld a frame.
    ///
    /// # Arguments
    /// - `ctx`: Last rendered field focus and popup state.
    ///
    /// # Returns
    /// The next edit or reply deadline. An expired edit blocked on user input
    /// waits for the next UI pass instead of keeping the event loop spinning.
    pub(crate) fn service_autosave(&mut self, ctx: &egui::Context) -> Option<Duration> {
        if self.save_in_flight || self.metadata_save_in_flight {
            self.reconcile_native_clipboard(ctx);
            let received = !self.backend.evt_rx.is_empty();
            self.drain_backend_events();
            if received || !(self.save_in_flight || self.metadata_save_in_flight) {
                ctx.request_repaint();
            }
        }
        // Use one timestamp so an edit cannot expire between the two checks.
        let now = Instant::now();
        if self.autosave_waits(now).any(|wait| wait.is_zero()) {
            self.maybe_autosave_draft(ctx);
        }
        let reply = (self.save_in_flight || self.metadata_save_in_flight)
            .then_some(BACKEND_EVENT_POLL_INTERVAL);
        self.autosave_waits(now)
            .filter(|wait| !wait.is_zero())
            .chain(reply)
            .min()
    }

    /// Service both timers without committing a provisional name or language selection.
    ///
    /// # Arguments
    /// - `ctx`: Current field focus and popup state.
    pub(in crate::app) fn maybe_autosave_draft(&mut self, ctx: &egui::Context) {
        // An occluded window runs logic without a UI pass. Each such wake
        // consumes the previous timer, including wakes before the deadline.
        if let Some(wait) = self
            .autosave_waits(Instant::now())
            .filter(|wait| !wait.is_zero())
            .min()
        {
            ctx.request_repaint_after(wait);
        }
        if self.language_and_body_changed() {
            if InputCombo::active(ctx) == Some(InputCombo::Language) {
                return;
            }
            if self.name_is_provisional(ctx) {
                self.maybe_autosave_body_and_language();
                return;
            }
        }
        self.maybe_autosave_metadata(ctx);
        self.maybe_autosave();
    }

    /// Save metadata after the delay once focused name and language edits settle.
    pub(in crate::app) fn maybe_autosave_metadata(&mut self, ctx: &egui::Context) {
        if self
            .metadata_edit_at
            .is_some_and(|edited| edited.elapsed() >= self.autosave_delay)
            && !self.metadata_save_in_flight
            && !self.version_ui.history_modal_open
            && !self.nav_probe_seed_active()
            && self.save_block_reason().is_none()
            && InputCombo::active(ctx) != Some(InputCombo::Language)
            && !self.name_is_provisional(ctx)
        {
            self.save_metadata_now();
        }
    }

    /// Escape can still cancel a focused name edit.
    fn name_is_provisional(&self, ctx: &egui::Context) -> bool {
        self.draft_title().is_some_and(|name| {
            self.selected_paste
                .as_ref()
                .is_some_and(|paste| name != paste.name)
                || self
                    .metadata_save_request
                    .as_ref()
                    .is_some_and(|sent| name != sent.name)
        }) && ctx.memory(|memory| {
            [TITLE_INPUT_ID, PROPERTIES_NAME_INPUT_ID]
                .into_iter()
                .any(|id| memory.has_focus(egui::Id::new(id)))
        })
    }

    /// Dispatches autosave once dirty content has been idle past the autosave delay.
    pub(in crate::app) fn maybe_autosave(&mut self) {
        if let Some(id) = self.due_content_autosave() {
            self.dispatch_content_save(id, "Autosave");
        }
    }

    /// Persist a body and its accepted language while text fields remain staged.
    fn maybe_autosave_body_and_language(&mut self) {
        if self.metadata_save_in_flight || self.queued_save.is_some() {
            return;
        }
        let (Some(id), Some(saved)) = (self.due_content_autosave(), self.selected_paste.as_ref())
        else {
            return;
        };
        // The reply confirms the persisted name and tags. Keep the text fields'
        // focus baseline and debounce timer because this write omits their drafts.
        let mut request = self.metadata_draft_snapshot(true);
        request.name.clone_from(&saved.name);
        request.tags_csv = format_tags_csv(&saved.tags);
        let write = self.metadata_write(id, request, None, None);
        self.dispatch_draft_write(write, "Autosave");
    }

    /// Identify the current paste when the body timer can dispatch a write.
    fn due_content_autosave(&self) -> Option<String> {
        // Keep both the last saved body and the working copy available to Restore.
        if self.version_ui.history_modal_open
            || self.nav_probe_seed_active()
            || self.save_block_reason().is_some()
            || self.save_in_flight
            || self.save_status != SaveStatus::Dirty
            || self.last_edit_at?.elapsed() < self.autosave_delay
        {
            return None;
        }
        self.selected_id.clone()
    }

    /// Forces immediate content save dispatch when the current paste is dirty.
    pub(in crate::app) fn save_now(&mut self) {
        if self.nav_probe_seed_active() {
            return;
        }
        if self.save_block_reason().is_some() {
            self.set_save_blocked_status();
            return;
        }
        if self.save_in_flight || self.save_status != SaveStatus::Dirty {
            return;
        }
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        self.dispatch_content_save(id, "Save");
    }

    /// Whether the editor has loaded the selected record, including its metadata.
    ///
    /// # Returns
    /// False while a selection still displays placeholder fields.
    pub(in crate::app) fn selected_paste_loaded(&self) -> bool {
        self.selected_paste
            .as_ref()
            .is_some_and(|paste| Some(&paste.id) == self.selected_id.as_ref())
    }

    /// Whether the user edited the metadata after its last dispatch.
    ///
    /// # Returns
    /// True for a newer draft, even if the user changed a field back to its original value.
    pub(in crate::app) fn metadata_request_changed(&self) -> bool {
        self.metadata_save_request.as_ref().is_some_and(|sent| {
            self.edit_name != sent.name
                || self.edit_language != sent.language
                || self.edit_language_is_manual != sent.language_is_manual
                || self.edit_tags != sent.tags_csv
        })
    }

    /// Body history captures the old language, so a language change must travel with the new body.
    ///
    /// # Returns
    /// True when a split save would change history or detection.
    pub(in crate::app) fn language_and_body_changed(&self) -> bool {
        self.save_status == SaveStatus::Dirty && self.language_change_pending()
    }

    /// A pending pin can change the stored language even if the user has
    /// already returned to the original selection in the meantime.
    fn language_change_pending(&self) -> bool {
        self.selected_paste.as_ref().is_some_and(|loaded| {
            (self.metadata_dirty && !self.draft_language_matches(loaded))
                || self.metadata_save_request.as_ref().is_some_and(|sent| {
                    sent.language != loaded.language
                        || sent.language_is_manual != loaded.language_is_manual
                })
        })
    }

    /// Identify a combined write.
    ///
    /// # Returns
    /// True when the content reply settles the metadata request too.
    pub(super) fn saving_metadata_with_content(&self) -> bool {
        self.metadata_save_request
            .as_ref()
            .is_some_and(|request| request.includes_body)
    }

    /// Dispatches metadata save for the current editor metadata draft when needed.
    pub(in crate::app) fn save_metadata_now(&mut self) {
        if self.save_block_reason().is_some() {
            self.set_save_blocked_status();
            return;
        }
        if self.queued_save.is_some() {
            // Apply and title blur must not overtake the captured write or
            // wait another autosave interval after it has been dispatched.
            if self.metadata_dirty {
                self.metadata_edit_at = Instant::now().checked_sub(self.autosave_delay);
            }
            return;
        }
        if !self.metadata_save_in_flight {
            self.metadata_edit_at = None;
        }
        if !self.metadata_dirty || self.metadata_save_in_flight || !self.selected_paste_loaded() {
            return;
        }
        let Some(id) = self.selected_id.clone() else {
            return;
        };
        let includes_body = self.language_and_body_changed();
        if includes_body && (self.save_in_flight || self.nav_probe_seed_active()) {
            return;
        }
        let write = self.draft_write(id, includes_body, true);
        self.dispatch_draft_write(write, "Metadata save");
    }

    fn metadata_draft_snapshot(&self, includes_body: bool) -> MetadataDraftSnapshot {
        MetadataDraftSnapshot {
            edit_at: self.metadata_edit_at,
            includes_body,
            name: self.edit_name.clone(),
            language: self.edit_language.clone(),
            language_is_manual: self.edit_language_is_manual,
            tags_csv: self.edit_tags.clone(),
        }
    }

    /// Apply resolved fields without overwriting changes made during the write.
    ///
    /// # Arguments
    /// - `paste`: Row returned by the completed write.
    /// - `request`: Fields that were current at dispatch, if still tracked.
    pub(super) fn accept_metadata_reply(
        &mut self,
        paste: Paste,
        request: Option<&MetadataDraftSnapshot>,
    ) {
        if self.metadata_matches_request(request, &paste) {
            self.sync_editor_metadata(&paste, true);
        } else if request.is_some_and(|sent| {
            self.edit_language == sent.language
                && self.edit_language_is_manual == sent.language_is_manual
        }) {
            self.edit_language = paste.language.clone();
            self.edit_language_is_manual = paste.language_is_manual;
        }
        self.selected_paste = Some(paste);
        self.refresh_metadata_dirty();
    }

    fn metadata_matches_request(
        &self,
        request: Option<&MetadataDraftSnapshot>,
        saved: &Paste,
    ) -> bool {
        let Some(request) = request else {
            return !self.metadata_dirty;
        };
        // A content acknowledgement can update the draft's language between
        // dispatch and this reply. The saved row confirms that change too.
        self.edit_name == request.name
            && self.edit_tags == request.tags_csv
            && (self.draft_language_matches(saved)
                || (self.edit_language == request.language
                    && self.edit_language_is_manual == request.language_is_manual))
    }
}
