//! Small state accessors shared across editor state code.

use super::LocalPasteApp;
use crate::backend::PasteSummary;

impl LocalPasteApp {
    /// Returns whether a detached version-history or diff window currently owns the workflow.
    ///
    /// # Returns
    /// `true` when History, Diff, or restore confirmation is open.
    pub(super) fn version_overlay_open(&self) -> bool {
        self.version_ui.history_modal_open
            || self.version_ui.diff_modal_open
            || self.version_ui.history_restore_confirm_open
    }

    /// Returns whether a modal keyboard overlay should block background editor routing.
    ///
    /// Non-modal chrome like the properties drawer is intentionally excluded so
    /// the editor can remain live beside it.
    ///
    /// # Returns
    /// `true` when a modal keyboard-owning surface is open.
    pub(super) fn keyboard_overlay_open(&self) -> bool {
        self.command_palette_open
            || self.paste_picker_open
            || self.shortcut_help_open
            || self.version_overlay_open()
    }

    /// Returns active buffer length in bytes.
    ///
    /// # Returns
    /// UTF-8 byte count from the virtual editor buffer.
    pub(super) fn active_text_len_bytes(&self) -> usize {
        self.virtual_editor_buffer.len_bytes()
    }

    /// Returns active buffer length in characters.
    ///
    /// # Returns
    /// Character count from the virtual editor buffer.
    pub(super) fn active_text_chars(&self) -> usize {
        self.virtual_editor_buffer.len_chars()
    }

    /// Returns active edit revision.
    ///
    /// # Returns
    /// Monotonic revision counter for the virtual editor buffer.
    pub(super) fn active_revision(&self) -> u64 {
        self.virtual_editor_buffer.revision()
    }

    /// Returns an owned snapshot of active editor text.
    ///
    /// # Returns
    /// Current content as a new [`String`].
    pub(super) fn active_snapshot(&self) -> String {
        self.virtual_editor_buffer.to_string()
    }

    /// Snapshot for storage without changing any in-progress IME composition.
    ///
    /// # Returns
    /// The working copy with provisional text replaced by the text it displaced.
    pub(super) fn draft_for_storage(&self) -> ropey::Rope {
        let mut draft = self.virtual_editor_buffer.rope().clone();
        let ime = &self.virtual_editor_state.ime;
        if let Some(range) = &ime.preedit_range {
            draft.remove(range.clone());
            draft.insert(range.start, &ime.original_text);
        }
        draft
    }

    /// Returns the current selected list/search summary when available.
    ///
    /// # Returns
    /// The best available summary for the selected paste across visible,
    /// cached, and palette result projections.
    pub(super) fn selected_paste_summary(&self) -> Option<&PasteSummary> {
        let selected_id = self.selected_id.as_deref()?;
        // Active search/palette projections can be fresher than `all_pastes`,
        // which is only refreshed by full list updates.
        self.pastes
            .iter()
            .find(|item| item.id.as_str() == selected_id)
            .or_else(|| {
                self.palette_search_results
                    .iter()
                    .find(|item| item.id.as_str() == selected_id)
            })
            .or_else(|| {
                self.all_pastes
                    .iter()
                    .find(|item| item.id.as_str() == selected_id)
            })
    }
}
