//! Database backup actions and feedback.

use super::{LocalPasteApp, SaveStatus};
use crate::backend::CoreCmd;

impl LocalPasteApp {
    /// Queues a backup once the editor has saved the current draft.
    pub(super) fn request_database_backup(&mut self) {
        if self.backup_pending {
            self.notify("Database backup is already in progress.", None);
        } else if self.restore_transition_active()
            || self.save_in_flight
            || self.metadata_save_in_flight
            || self.save_status == SaveStatus::Saving
        {
            self.notify(
                "Wait for the current save or restore to finish before backing up.",
                None,
            );
        } else if self.save_status == SaveStatus::Dirty || self.metadata_dirty {
            self.notify("Save your changes before backing up the database.", None);
        } else if self.send_backend_cmd_or_status(
            CoreCmd::BackupDatabase {
                db_path: self.db_path.clone(),
            },
            "Backup failed: backend unavailable.",
        ) {
            self.backup_pending = true;
            self.set_status("Backing up database...");
        }
    }

    /// Reports where the database snapshot was published or why it failed.
    pub(super) fn finish_database_backup(&mut self, result: Result<String, String>) {
        if !std::mem::take(&mut self.backup_pending) {
            return;
        }
        match result {
            Ok(path) if !path.is_empty() => self.set_status(format!("Backup saved to {path}")),
            Ok(_) => self.notify("Backup failed: database file is missing.", None),
            Err(error) => self.notify(format!("Backup failed: {error}"), None),
        }
    }

    /// Opens this store's backup directory in the desktop file manager.
    pub(super) fn open_backup_location(&mut self) {
        if self.send_backend_cmd_or_status(
            CoreCmd::OpenBackupLocation {
                db_path: self.db_path.clone(),
            },
            "Could not open backup location: backend unavailable.",
        ) {
            self.set_status("Opening backup location...");
        }
    }
}
