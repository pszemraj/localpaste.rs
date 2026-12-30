//! Paste CRUD command handlers for the GUI backend worker.

use super::{send_error, PendingDeletedPaste, WorkerState, DELETE_UNDO_TTL};
use crate::backend::{CoreErrorSource, CoreEvent};
use chrono::{Duration as ChronoDuration, Utc};
use localpaste_core::{
    db::TransactionOps,
    diff::DiffResponse,
    error::AppError,
    models::paste::{self, UpdatePasteRequest},
    naming,
    validation::paste_content_size_error,
};
use tracing::{error, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PasteLoadRoute {
    Selection(u64),
    Copy(u64),
    DiffTarget,
}

/// Fetches a paste by id and emits load/missing/error events.
///
/// # Arguments
/// - `state`: Worker state containing db and event channel handles.
/// - `id`: Paste id to load.
/// - `selection_epoch`: Editor epoch echoed on every selection-load outcome.
pub(super) fn handle_get_paste(state: &mut WorkerState, id: String, selection_epoch: u64) {
    handle_get_paste_for_route(state, id, PasteLoadRoute::Selection(selection_epoch));
}

/// Fetches a paste body for a picker copy action without loading it into the editor.
///
/// # Arguments
/// - `state`: Worker state containing db and event channel handles.
/// - `id`: Paste id to load for copying.
/// - `request_id`: Copy request identity echoed on every outcome.
pub(super) fn handle_get_paste_for_copy(state: &mut WorkerState, id: String, request_id: u64) {
    handle_get_paste_for_route(state, id, PasteLoadRoute::Copy(request_id));
}

/// Fetches a detached diff target paste by id and emits diff-specific events.
///
/// # Arguments
/// - `state`: Worker state containing db and event channel handles.
/// - `id`: Paste id to load for detached comparison.
pub(super) fn handle_get_diff_target_paste(state: &mut WorkerState, id: String) {
    handle_get_paste_for_route(state, id, PasteLoadRoute::DiffTarget);
}

fn handle_get_paste_for_route(state: &mut WorkerState, id: String, route: PasteLoadRoute) {
    match state.db.pastes.get(&id) {
        Ok(Some(paste)) => {
            let event = match route {
                PasteLoadRoute::Selection(selection_epoch) => CoreEvent::PasteLoaded {
                    paste,
                    selection_epoch,
                },
                PasteLoadRoute::Copy(request_id) => {
                    CoreEvent::PasteCopyLoaded { paste, request_id }
                }
                PasteLoadRoute::DiffTarget => CoreEvent::DiffTargetLoaded { paste },
            };
            let _ = state.evt_tx.send(event);
        }
        Ok(None) => {
            let event = match route {
                PasteLoadRoute::Selection(selection_epoch) => CoreEvent::PasteSelectionMissing {
                    id,
                    selection_epoch,
                },
                PasteLoadRoute::Copy(request_id) => CoreEvent::PasteCopyMissing { id, request_id },
                PasteLoadRoute::DiffTarget => CoreEvent::DiffTargetMissing { id },
            };
            let _ = state.evt_tx.send(event);
        }
        Err(err) => {
            let (log_label, event) = match route {
                PasteLoadRoute::Selection(selection_epoch) => (
                    "backend get failed",
                    CoreEvent::PasteLoadFailed {
                        id,
                        selection_epoch,
                        message: format!("Get failed: {}", err),
                    },
                ),
                PasteLoadRoute::Copy(request_id) => (
                    "backend copy get failed",
                    CoreEvent::PasteCopyLoadFailed {
                        id,
                        request_id,
                        message: format!("Copy failed: {}", err),
                    },
                ),
                PasteLoadRoute::DiffTarget => (
                    "backend diff target get failed",
                    CoreEvent::DiffTargetLoadFailed {
                        id,
                        message: format!("Diff load failed: {}", err),
                    },
                ),
            };
            error!("{}: {}", log_label, err);
            let _ = state.evt_tx.send(event);
        }
    }
}

/// Creates a new paste from raw content and emits `PasteCreated` on success.
///
/// # Arguments
/// - `state`: Worker state containing db and event channel handles.
/// - `request_id`: Editor creation request to acknowledge.
/// - `content`: Paste body content.
pub(super) fn handle_create_paste(state: &mut WorkerState, request_id: u64, content: String) {
    if let Some(message) = paste_content_size_error(content.len(), state.max_paste_size) {
        let _ = state.evt_tx.send(CoreEvent::PasteCreateFailed {
            request_id,
            content,
            message,
        });
        return;
    }
    let paste = paste::Paste::new(content, naming::generate_name());
    match state.db.pastes.create(&paste) {
        Ok(()) => {
            state.query_cache.invalidate();
            let _ = state.evt_tx.send(CoreEvent::PasteCreated {
                request_id: Some(request_id),
                paste,
            });
        }
        Err(err) => {
            error!("backend create failed: {}", err);
            let _ = state.evt_tx.send(CoreEvent::PasteCreateFailed {
                request_id,
                content: paste.content,
                message: format!("Create failed: {}", err),
            });
        }
    }
}

/// Apply a content or metadata command and acknowledge its save channel.
///
/// # Arguments
/// - `state`: Worker handling the save.
/// - `id`: Paste to update.
/// - `content`: Optional editor snapshot, checked before materializing a string.
/// - `update`: Metadata patch to apply in the same transaction.
pub(super) fn handle_update_paste(
    state: &mut WorkerState,
    id: String,
    content: Option<ropey::Rope>,
    mut update: UpdatePasteRequest,
) {
    if let Some(content) = content {
        if let Some(message) = paste_content_size_error(content.len_bytes(), state.max_paste_size) {
            send_error(&state.evt_tx, CoreErrorSource::SaveContent, message);
            return;
        }
        update.content = Some(content.to_string());
    }
    let saves_content = update.content.is_some();
    let result = localpaste_server::locks::update_paste_guarded(
        &state.db,
        &state.locks,
        &id,
        update,
        Some(&state.lock_owner_id),
    );
    match result {
        Ok(saved) => {
            state.query_cache.invalidate();
            let event = match saved {
                Some(paste) if saves_content => CoreEvent::PasteSaved { paste },
                Some(paste) => CoreEvent::PasteMetaSaved { paste },
                None => CoreEvent::PasteMissing { id },
            };
            let _ = state.evt_tx.send(event);
        }
        Err(err) => {
            let (source, label) = if saves_content {
                (CoreErrorSource::SaveContent, "Update")
            } else {
                (CoreErrorSource::SaveMetadata, "Metadata update")
            };
            error!("backend {label} failed: {err}");
            send_error(&state.evt_tx, source, format!("{label} failed: {err}"));
        }
    }
}

/// Deletes a paste under folder-transaction and lock guards.
///
/// # Arguments
/// - `state`: Worker state containing db, locks, and event channel handles.
/// - `id`: Paste id to delete.
pub(super) fn handle_delete_paste(state: &mut WorkerState, id: String) {
    state.delete_undo_seq = state.delete_undo_seq.wrapping_add(1);
    let undo_token = format!(
        "delete-{}-{}",
        Utc::now().timestamp_millis(),
        state.delete_undo_seq
    );
    let expires_at = std::time::Instant::now() + DELETE_UNDO_TTL;
    let expires_at_ms = (Utc::now()
        + ChronoDuration::from_std(DELETE_UNDO_TTL)
            .unwrap_or_else(|_| ChronoDuration::seconds(10)))
    .timestamp_millis();
    let deleted = {
        let (folder_guard, _mutation_guard) =
            match localpaste_server::locks::acquire_folder_scoped_mutation_guards(
                &state.db,
                state.locks.as_ref(),
                id.as_str(),
                "Paste is currently open for editing.",
                Some(&state.lock_owner_id),
            ) {
                Ok(guards) => guards,
                Err(err) => {
                    let _ = state.evt_tx.send(CoreEvent::PasteDeleteFailed {
                        id,
                        message: format!("Delete failed: {}", err),
                    });
                    return;
                }
            };

        match TransactionOps::delete_paste_with_folder_staged_undo_locked(
            &state.db,
            &folder_guard,
            &id,
            undo_token.as_str(),
            expires_at_ms,
        ) {
            Ok(deleted) => Ok((deleted, Some(undo_token))),
            Err(err @ AppError::VersionContentMissing { .. }) => {
                warn!(
                    paste_id = id.as_str(),
                    "delete undo staging could not copy historical version content; deleting without undo: {}",
                    err
                );
                state
                    .db
                    .pastes
                    .delete(&id, Some(&folder_guard))
                    .map(|deleted| (deleted, None))
            }
            Err(err) => Err(err),
        }
    };
    match deleted {
        Ok((true, undo_token)) => {
            state.query_cache.invalidate();
            if let Some(token) = &undo_token {
                state.deleted_paste_undo.push_back(PendingDeletedPaste {
                    token: token.clone(),
                    expires_at,
                });
                state.prune_delete_undo_queue();
            }
            let _ = state
                .evt_tx
                .send(CoreEvent::PasteDeleted { id, undo_token });
        }
        Ok((false, _)) => {
            state.query_cache.invalidate();
            let _ = state.evt_tx.send(CoreEvent::PasteMissing { id });
        }
        Err(err) => {
            error!("backend delete failed: {}", err);
            let _ = state.evt_tx.send(CoreEvent::PasteDeleteFailed {
                id,
                message: format!("Delete failed: {}", err),
            });
        }
    }
}

/// Restores a recently deleted paste from the backend undo buffer.
///
/// # Arguments
/// - `state`: Worker state containing db, undo buffer, and event channel handles.
/// - `undo_token`: Token emitted by a prior delete event.
pub(super) fn handle_restore_deleted_paste(state: &mut WorkerState, undo_token: String) {
    state.prune_delete_undo_queue();
    let restored = if let Some(index) = state
        .deleted_paste_undo
        .iter()
        .position(|entry| entry.token == undo_token)
    {
        let result = TransactionOps::restore_deleted_paste_by_token(&state.db, &undo_token);
        if result.is_ok() {
            state.deleted_paste_undo.remove(index);
        }
        result
    } else {
        Ok(None)
    };
    match restored {
        Ok(Some(paste)) => {
            state.query_cache.invalidate();
            let _ = state
                .evt_tx
                .send(CoreEvent::PasteRestored { paste, undo_token });
        }
        Ok(None) => {
            let _ = state.evt_tx.send(CoreEvent::PasteRestoreFailed {
                undo_token,
                message: "Undo delete expired.".to_string(),
                retryable: false,
            });
        }
        Err(err) => {
            error!("backend restore deleted paste failed: {}", err);
            let _ = state.evt_tx.send(CoreEvent::PasteRestoreFailed {
                undo_token,
                message: format!("Undo delete failed: {}", err),
                retryable: true,
            });
        }
    }
}

/// Lists historical versions for a paste and emits version events.
///
/// # Arguments
/// - `state`: Worker state containing db and event channel handles.
/// - `id`: Paste id to inspect.
/// - `limit`: Maximum version rows to return.
pub(super) fn handle_list_paste_versions(state: &mut WorkerState, id: String, limit: usize) {
    match state.db.pastes.list_versions(id.as_str(), Some(limit)) {
        Ok(Some(items)) => {
            let _ = state
                .evt_tx
                .send(CoreEvent::PasteVersionsLoaded { id, items });
        }
        Ok(None) => {
            let _ = state.evt_tx.send(CoreEvent::PasteMissing { id });
        }
        Err(err) => {
            error!("backend list versions failed: {}", err);
            send_error(
                &state.evt_tx,
                CoreErrorSource::Other,
                format!("List versions failed: {}", err),
            );
        }
    }
}

/// Loads one historical version snapshot and emits version load/missing events.
///
/// # Arguments
/// - `state`: Worker state containing db and event channel handles.
/// - `id`: Paste id to inspect.
/// - `version_id_ms`: Historical version id to load.
pub(super) fn handle_get_paste_version(state: &mut WorkerState, id: String, version_id_ms: u64) {
    match state.db.pastes.get_version(id.as_str(), version_id_ms) {
        Ok(Some(snapshot)) => {
            let _ = state
                .evt_tx
                .send(CoreEvent::PasteVersionLoaded { snapshot });
        }
        Ok(None) => match state.db.pastes.get(id.as_str()) {
            Ok(Some(_)) => {
                let message = format!("Version {} not found for paste {}.", version_id_ms, id);
                let _ = state.evt_tx.send(CoreEvent::PasteVersionLoadFailed {
                    paste_id: id,
                    version_id_ms,
                    message,
                });
            }
            Ok(None) => {
                let _ = state.evt_tx.send(CoreEvent::PasteMissing { id });
            }
            Err(err) => {
                let _ = state.evt_tx.send(CoreEvent::PasteVersionLoadFailed {
                    paste_id: id,
                    version_id_ms,
                    message: format!("Get version failed: {}", err),
                });
            }
        },
        Err(err) => {
            error!("backend get version failed: {}", err);
            let _ = state.evt_tx.send(CoreEvent::PasteVersionLoadFailed {
                paste_id: id,
                version_id_ms,
                message: format!("Get version failed: {}", err),
            });
        }
    }
}

/// Restore a historical snapshot under the editor's existing lock.
///
/// # Arguments
/// - `state`: Database and backend event channel.
/// - `id`: Paste being edited.
/// - `version_id_ms`: Confirmed snapshot.
/// - `draft`: Editor changes to preserve before replacing the head.
pub(super) fn handle_restore_version(
    state: &mut WorkerState,
    id: String,
    version_id_ms: u64,
    draft: Option<paste::RestoreDraft>,
) {
    let result = localpaste_server::locks::acquire_paste_mutation_guard(
        state.locks.as_ref(),
        &id,
        "Paste is currently open for editing.",
        Some(&state.lock_owner_id),
    )
    .and_then(|_guard| {
        state
            .db
            .pastes
            .restore_version(&id, version_id_ms, state.max_paste_size, draft)?
            .ok_or(AppError::NotFound)
    });

    match result {
        Ok(paste) => {
            state.query_cache.invalidate();
            let _ = state.evt_tx.send(CoreEvent::PasteVersionRestored { paste });
            let limit = state.db.paste_version_retention_limit();
            handle_list_paste_versions(state, id, limit);
        }
        Err(err) => {
            let _ = state.evt_tx.send(CoreEvent::PasteVersionRestoreFailed {
                id,
                message: format!("Restore failed: {err}"),
            });
        }
    }
}

/// Duplicates a historical version into a new paste.
///
/// # Arguments
/// - `state`: Worker state containing db and event channel handles.
/// - `id`: Source paste id.
/// - `version_id_ms`: Source historical version id.
/// - `name`: Optional explicit name for the duplicate.
pub(super) fn handle_duplicate_paste_version(
    state: &mut WorkerState,
    id: String,
    version_id_ms: u64,
    name: Option<String>,
) {
    match state.db.pastes.duplicate_from_version(
        id.as_str(),
        version_id_ms,
        state.max_paste_size,
        name,
    ) {
        Ok(Some(paste)) => {
            state.query_cache.invalidate();
            let _ = state.evt_tx.send(CoreEvent::PasteCreated {
                request_id: None,
                paste,
            });
        }
        Ok(None) => match state.db.pastes.get(id.as_str()) {
            Ok(Some(_)) => send_error(
                &state.evt_tx,
                CoreErrorSource::Other,
                format!(
                    "Duplicate version failed: version {} not found.",
                    version_id_ms
                ),
            ),
            Ok(None) => {
                let _ = state.evt_tx.send(CoreEvent::PasteMissing { id });
            }
            Err(err) => send_error(
                &state.evt_tx,
                CoreErrorSource::Other,
                format!("Duplicate version failed: {}", err),
            ),
        },
        Err(err) => {
            error!("backend duplicate version failed: {}", err);
            send_error(
                &state.evt_tx,
                CoreErrorSource::Other,
                format!("Duplicate version failed: {}", err),
            );
        }
    }
}

/// Computes a diff preview from explicit left/right text snapshots off the UI thread.
///
/// # Arguments
/// - `state`: Worker state containing event channel handles.
/// - `request_id`: Caller-owned request token used to drop stale preview results.
/// - `left_text`: Frozen current-editor snapshot for the diff left side.
/// - `right_text`: Frozen comparison target snapshot for the diff right side.
pub(super) fn handle_compute_diff_preview(
    state: &mut WorkerState,
    request_id: u64,
    left_text: String,
    right_text: String,
) {
    let diff = DiffResponse::from_text(&left_text, &right_text);
    let _ = state
        .evt_tx
        .send(CoreEvent::DiffPreviewComputed { request_id, diff });
}
