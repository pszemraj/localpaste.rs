//! UI-facing feedback helpers for status, toasts, and export completion.
//!
//! Routine confirmations and progress updates appear in the status bar.
//! Alerts and actions such as Undo also raise a toast.

use super::state_ops::filters::{export_filename, language_extension};
use super::{
    ExportCompletion, LocalPasteApp, StatusMessage, ToastAction, ToastMessage, DELETE_UNDO_LIMIT,
    STATUS_TTL, TOAST_LIMIT, UNDO_DELETE_TOAST_TTL,
};
use crate::backend::CoreCmd;
use std::time::Instant;

impl LocalPasteApp {
    /// Shows a routine confirmation or progress message in the status bar only.
    pub(super) fn set_status(&mut self, text: impl Into<String>) {
        self.show_status(text.into(), false);
    }

    fn show_status(&mut self, text: String, alert: bool) {
        self.status = Some(StatusMessage {
            text,
            alert,
            expires_at: Instant::now() + STATUS_TTL,
        });
    }

    /// Publishes an alert in the status bar and toast queue.
    ///
    /// # Arguments
    /// - `text`: User-facing message.
    /// - `action`: Optional action displayed next to the toast message.
    pub(super) fn notify(&mut self, text: impl Into<String>, action: Option<ToastAction>) {
        let text = text.into();
        self.show_status(text.clone(), true);
        let expires_at = action
            .is_some()
            .then(|| Instant::now() + UNDO_DELETE_TOAST_TTL);
        if let Some(last) = self.toasts.back_mut() {
            if last.text == text && last.action == action {
                last.expires_at = expires_at;
                return;
            }
        }
        // Undo slots track the backend tokens. They cannot crowd out warnings.
        let actionable = action.is_some();
        let limit = if actionable {
            DELETE_UNDO_LIMIT
        } else {
            TOAST_LIMIT
        };
        if let Some((index, _)) = self
            .toasts
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, toast)| toast.action.is_some() == actionable)
            .nth(limit - 1)
        {
            self.toasts.remove(index);
        }
        self.toasts.push_back(ToastMessage {
            text,
            expires_at,
            action,
        });
    }

    /// Removes every toast whose expiration has passed.
    pub(super) fn prune_expired_toasts(&mut self, now: Instant) {
        self.toasts
            .retain(|toast| toast.expires_at.is_none_or(|deadline| now < deadline));
    }

    /// Removes any pending undo-delete toast for a consumed or expired token.
    pub(super) fn remove_undo_toast(&mut self, undo_token: &str) {
        self.toasts.retain(|toast| {
            !matches!(
                &toast.action,
                Some(ToastAction::UndoDelete { undo_token: token }) if token == undo_token
            )
        });
    }

    /// Returns the next toast expiration time, regardless of queue order.
    ///
    /// # Returns
    /// Earliest toast expiration, or `None` when no timer has started.
    pub(super) fn next_toast_expiration(&self) -> Option<Instant> {
        self.toasts
            .iter()
            .filter_map(|toast| toast.expires_at)
            .min()
    }

    /// Requests restoration of a recently deleted paste from an undo token.
    pub(super) fn restore_deleted_paste(&mut self, undo_token: String) {
        let toast_is_live = self.toasts.iter().any(|toast| {
            matches!(
                &toast.action,
                Some(ToastAction::UndoDelete { undo_token: token }) if token == &undo_token
            )
        });
        if !toast_is_live {
            return;
        }
        if self.pending_undo_restore_tokens.contains(&undo_token) {
            return;
        }
        let sent = self.send_backend_cmd_or_status(
            CoreCmd::RestoreDeletedPaste {
                undo_token: undo_token.clone(),
            },
            "Undo delete failed: backend unavailable.",
        );
        if sent {
            self.pending_undo_restore_tokens.insert(undo_token);
            self.set_status("Restoring deleted paste...");
        }
    }

    /// Starts asynchronous export of the selected paste to a user-chosen file path.
    pub(super) fn export_selected_paste(&mut self) {
        let Some(paste_id) = self.selected_paste.as_ref().map(|paste| paste.id.clone()) else {
            self.notify("Nothing selected to export.", None);
            return;
        };
        if self.export_result_rx.is_some() {
            self.notify("Export already in progress.", None);
            return;
        }
        let extension = language_extension(self.edit_language.as_deref());
        let default_name = export_filename(&self.edit_name, extension);
        let suffix = default_name
            .rsplit_once('.')
            .map_or(extension, |(_, suffix)| suffix);
        let dialog = rfd::FileDialog::new()
            .set_file_name(default_name.as_str())
            .add_filter("Text", &[suffix]);
        let Some(path) = dialog.save_file() else {
            return;
        };

        let content = self.draft_for_storage().to_string();
        let path_for_write = path.clone();
        let completion = ExportCompletion {
            paste_id,
            path: path.to_string_lossy().to_string(),
            result: Ok(()),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        self.export_result_rx = Some(rx);
        std::thread::spawn(move || {
            let mut completion = completion;
            completion.result =
                std::fs::write(&path_for_write, content).map_err(|err| err.to_string());
            let _ = tx.send(completion);
        });
        self.set_status("Export started...");
    }

    /// Polls asynchronous export completion and reports success/failure to status.
    pub(super) fn poll_export_result(&mut self) {
        let completion = {
            let Some(rx) = self.export_result_rx.as_ref() else {
                return;
            };
            match rx.try_recv() {
                Ok(completion) => Some(completion),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.export_result_rx = None;
                    self.notify("Export failed: worker disconnected.", None);
                    return;
                }
            }
        };
        let Some(completion) = completion else {
            return;
        };
        self.export_result_rx = None;
        match completion.result {
            Ok(()) => {
                self.set_status(format!(
                    "Exported {} to {}",
                    completion.paste_id, completion.path
                ));
            }
            Err(err) => {
                self.notify(format!("Export failed: {}", err), None);
            }
        }
    }
}
