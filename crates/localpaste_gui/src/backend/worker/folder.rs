//! Folder command handlers for the GUI backend worker.

use super::{send_error, WorkerState};
use crate::backend::{CoreErrorSource, CoreEvent};
use localpaste_core::folder_ops::{delete_folder_tree_and_migrate_guarded, save_folder};
use tracing::error;

/// Loads all folders and emits a `FoldersLoaded` or error event.
pub(super) fn handle_list_folders(state: &mut WorkerState) {
    match state.db.folders.list() {
        Ok(items) => {
            let _ = state.evt_tx.send(CoreEvent::FoldersLoaded { items });
        }
        Err(err) => {
            error!("backend list folders failed: {}", err);
            send_error(
                &state.evt_tx,
                CoreErrorSource::Other,
                format!("List folders failed: {}", err),
            );
        }
    }
}

/// Save a folder and publish its result.
///
/// # Arguments
/// - `state`: Backend database, cache, and event channel.
/// - `id`: Existing folder id, or `None` to create a folder.
/// - `name`: Folder display name.
/// - `parent_id`: Requested parent id.
pub(super) fn handle_save_folder(
    state: &mut WorkerState,
    id: Option<&str>,
    name: String,
    parent_id: Option<String>,
) {
    let operation = if id.is_some() { "Update" } else { "Create" };
    match save_folder(&state.db, id, name, parent_id) {
        Ok(folder) => {
            state.query_cache.invalidate();
            let _ = state.evt_tx.send(CoreEvent::FolderSaved { folder });
        }
        Err(localpaste_core::AppError::NotFound) if id.is_some() => {
            send_error(
                &state.evt_tx,
                CoreErrorSource::Other,
                "Update folder failed: folder not found".to_string(),
            );
        }
        Err(err) => {
            error!(operation, "backend folder save failed: {err}");
            send_error(
                &state.evt_tx,
                CoreErrorSource::Other,
                format!("{operation} folder failed: {err}"),
            );
        }
    }
}

/// Deletes a folder subtree under lock and emits `FolderDeleted` on success.
///
/// # Arguments
/// - `state`: Worker state containing db, locks, and event channel handles.
/// - `id`: Folder id to delete.
pub(super) fn handle_delete_folder(state: &mut WorkerState, id: String) {
    let delete_result =
        delete_folder_tree_and_migrate_guarded(&state.db, &id, |affected_paste_ids| {
            state
                .locks
                .begin_batch_mutation(affected_paste_ids.iter())
                .map_err(localpaste_server::locks::map_folder_delete_lock_error)
        });

    match delete_result {
        Ok(_) => {
            state.query_cache.invalidate();
            let _ = state.evt_tx.send(CoreEvent::FolderDeleted { id });
        }
        Err(err) => {
            error!("backend delete folder failed: {}", err);
            send_error(
                &state.evt_tx,
                CoreErrorSource::Other,
                format!("Delete folder failed: {}", err),
            );
        }
    }
}
