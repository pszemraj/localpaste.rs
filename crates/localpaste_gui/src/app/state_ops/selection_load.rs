//! Selection-load reply ownership across editor replacements and lock handoffs.

use super::{CoreEvent, EditorOpenPhase, EditorOpenTarget, LocalPasteApp};

impl LocalPasteApp {
    /// Release the failed load's lock but retain writes destined for an existing row.
    ///
    /// # Arguments
    /// - `id`: Current target whose read failed, distinct from a missing paste.
    /// - `message`: Backend diagnostic to keep visible during recovery.
    pub(super) fn handle_failed_selection_load(&mut self, id: String, message: String) {
        let retry = self.pending_editor_open.take_if(|opening| {
            opening.id() == Some(&id)
                && matches!(
                    opening.target,
                    EditorOpenTarget::Created(_) | EditorOpenTarget::Append(_)
                )
        });
        let pinned = self.picker_selection_pin.as_ref() == Some(&id);
        self.deferred_close_started_at = None;
        self.clear_picker_selection_context_for(&id);
        self.clear_selection();
        if let Some(mut opening) = retry {
            opening.phase = EditorOpenPhase::TargetUnavailable;
            self.pending_editor_open = Some(opening);
            self.queue_pending_selection(id.clone());
            if pinned {
                self.pin_queued_selection(id);
            }
        }
        self.notify(message, None);
    }

    /// Accepts selection-load outcomes only for the current paste and editor epoch.
    ///
    /// A revisited id may have replies queued from before its edit lock was released.
    ///
    /// # Returns
    /// `true` for matching selection loads and events unrelated to selection loading.
    pub(super) fn selection_load_is_current(&self, event: &CoreEvent) -> bool {
        let selection_load = match event {
            CoreEvent::PasteLoaded {
                paste,
                selection_epoch,
            } => Some((paste.id.as_str(), *selection_epoch)),
            CoreEvent::PasteSelectionMissing {
                id,
                selection_epoch,
            }
            | CoreEvent::PasteLoadFailed {
                id,
                selection_epoch,
                ..
            } => Some((id.as_str(), *selection_epoch)),
            _ => None,
        };
        selection_load.is_none_or(|(id, epoch)| {
            self.selected_id.as_deref() == Some(id) && self.active_buffer_epoch == epoch
        })
    }
}
