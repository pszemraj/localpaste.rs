//! Persistent deleted-paste undo transactions.

use super::folder::read_assignable_folder;
use super::tables::{
    DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, FOLDERS,
    FOLDERS_DELETING, PASTES, PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META,
};
use super::transactions::{apply_folder_count_transition, FolderTxnGuard, TransactionOps};
use super::Database;
use crate::db::paste::{deserialize_paste, reverse_timestamp_key, write_paste_rows};
use crate::db::time_util::unix_timestamp_millis;
use crate::db::versioning::{decode_version_meta_list, encode_version_meta_list};
use crate::error::AppError;
use crate::models::paste::{DeletedPasteRecord, Paste};
use redb::{ReadableDatabase, ReadableTable};
use std::time::SystemTime;

fn move_version_history(
    from_meta: &mut redb::Table<&str, &[u8]>,
    from_content: &mut redb::Table<(&str, u64), &[u8]>,
    from_id: &str,
    to_meta: &mut redb::Table<&str, &[u8]>,
    to_content: &mut redb::Table<(&str, u64), &[u8]>,
    to_id: &str,
    missing_version: impl Fn(u64) -> AppError,
) -> Result<(), AppError> {
    let versions =
        decode_version_meta_list(from_meta.get(from_id)?.as_ref().map(|value| value.value()))?;
    for version in &versions {
        let id = version.version_id_ms;
        let content = from_content
            .remove((from_id, id))?
            .ok_or_else(|| missing_version(id))?;
        to_content.insert((to_id, id), content.value())?;
    }
    let _ = from_meta.remove(from_id)?;
    let encoded = encode_version_meta_list(&versions)?;
    to_meta.insert(to_id, encoded.as_slice())?;
    Ok(())
}

fn remove_deleted_paste_undo_rows(
    deleted_pastes: &mut redb::Table<&str, &[u8]>,
    deleted_versions_meta: &mut redb::Table<&str, &[u8]>,
    deleted_versions_content: &mut redb::Table<(&str, u64), &[u8]>,
    token: &str,
) -> Result<bool, AppError> {
    let removed_paste = deleted_pastes.remove(token)?.is_some();
    if let Some(meta_guard) = deleted_versions_meta.remove(token)? {
        if let Err(err) = decode_version_meta_list(Some(meta_guard.value())) {
            tracing::warn!(
                undo_token = token,
                "discarding unreadable staged delete-undo version metadata: {err}"
            );
        }
    }
    deleted_versions_content.retain_in((token, 0)..=(token, u64::MAX), |_, _| false)?;
    Ok(removed_paste)
}

impl TransactionOps {
    /// Atomically delete a paste into persistent undo staging.
    ///
    /// # Arguments
    /// - `db`: Open database handle.
    /// - `paste_id`: Paste id to remove.
    /// - `undo_token`: Token used to restore the staged tombstone.
    /// - `expires_at_ms`: Absolute expiration time in Unix milliseconds.
    ///
    /// # Returns
    /// `Ok(true)` when a paste was staged, `Ok(false)` when missing.
    ///
    /// # Errors
    /// Returns an error when storage access, serialization, or tombstone staging fails.
    pub fn delete_paste_with_folder_staged_undo(
        db: &Database,
        paste_id: &str,
        undo_token: &str,
        expires_at_ms: i64,
    ) -> Result<bool, AppError> {
        let guard = Self::acquire_folder_txn_guard(db)?;
        Self::delete_paste_with_folder_staged_undo_locked(
            db,
            &guard,
            paste_id,
            undo_token,
            expires_at_ms,
        )
    }

    /// Delete a paste into persistent undo staging while holding the folder guard.
    ///
    /// # Arguments
    /// - `db`: Open database handle.
    /// - `_folder_guard`: Active folder transaction guard for this critical section.
    /// - `paste_id`: Paste id to remove.
    /// - `undo_token`: Token used to restore the staged tombstone.
    /// - `expires_at_ms`: Absolute expiration time in Unix milliseconds.
    ///
    /// # Returns
    /// `Ok(true)` when a paste was staged, `Ok(false)` when missing.
    ///
    /// # Errors
    /// Returns an error when storage access, serialization, or tombstone staging fails.
    pub fn delete_paste_with_folder_staged_undo_locked(
        db: &Database,
        _folder_guard: &FolderTxnGuard<'_>,
        paste_id: &str,
        undo_token: &str,
        expires_at_ms: i64,
    ) -> Result<bool, AppError> {
        let write_txn = db.db.begin_write()?;
        let deleted = {
            let mut pastes = write_txn.open_table(PASTES)?;
            let mut versions_meta = write_txn.open_table(PASTE_VERSIONS_META)?;
            let mut versions_content = write_txn.open_table(PASTE_VERSIONS_CONTENT)?;
            let mut folders = write_txn.open_table(FOLDERS)?;
            let mut deleted_pastes = write_txn.open_table(DELETED_PASTES)?;
            let mut deleted_versions_meta = write_txn.open_table(DELETED_PASTE_VERSIONS_META)?;
            let mut deleted_versions_content =
                write_txn.open_table(DELETED_PASTE_VERSIONS_CONTENT)?;

            if deleted_pastes.get(undo_token)?.is_some() {
                return Err(AppError::StorageMessage(format!(
                    "Delete undo token '{}' already exists",
                    undo_token
                )));
            }
            let Some(old_guard) = pastes.get(paste_id)? else {
                return Ok(false);
            };
            let paste = deserialize_paste(old_guard.value())?;
            let old_recency_key = reverse_timestamp_key(paste.updated_at);
            let old_folder_id = paste.folder_id.clone();
            drop(old_guard);

            move_version_history(
                &mut versions_meta,
                &mut versions_content,
                paste_id,
                &mut deleted_versions_meta,
                &mut deleted_versions_content,
                undo_token,
                |version_id_ms| AppError::VersionContentMissing {
                    paste_id: paste_id.to_owned(),
                    version_id_ms,
                },
            )?;

            let deleted_record = DeletedPasteRecord {
                paste,
                expires_at_ms,
            };
            let encoded_record = bincode::serialize(&deleted_record)?;
            deleted_pastes.insert(undo_token, encoded_record.as_slice())?;
            write_paste_rows(
                &write_txn,
                &mut pastes,
                paste_id,
                Some(old_recency_key),
                None,
            )?;
            apply_folder_count_transition(&mut folders, old_folder_id.as_deref(), None)?;
            true
        };

        write_txn.commit()?;
        Ok(deleted)
    }

    /// Permanently discard a staged deleted-paste undo token.
    ///
    /// # Arguments
    /// - `db`: Open database handle.
    /// - `undo_token`: Token to discard.
    ///
    /// # Returns
    /// `Ok(true)` when a staged paste row was removed.
    ///
    /// # Errors
    /// Returns an error when storage access or deserialization fails.
    pub fn discard_deleted_paste_undo(db: &Database, undo_token: &str) -> Result<bool, AppError> {
        let write_txn = db.db.begin_write()?;
        let removed = {
            let mut deleted_pastes = write_txn.open_table(DELETED_PASTES)?;
            let mut deleted_versions_meta = write_txn.open_table(DELETED_PASTE_VERSIONS_META)?;
            let mut deleted_versions_content =
                write_txn.open_table(DELETED_PASTE_VERSIONS_CONTENT)?;
            remove_deleted_paste_undo_rows(
                &mut deleted_pastes,
                &mut deleted_versions_meta,
                &mut deleted_versions_content,
                undo_token,
            )?
        };
        write_txn.commit()?;
        Ok(removed)
    }

    /// Permanently discard every staged deleted-paste undo token.
    ///
    /// Delete undo is a short GUI affordance, not durable history. Startup and
    /// backend reinitialization use this to remove persisted tombstones that no
    /// longer have an in-memory undo token or visible UI affordance.
    ///
    /// # Arguments
    /// - `db`: Open database handle.
    ///
    /// # Returns
    /// Tokens discarded from persistent undo staging.
    ///
    /// # Errors
    /// Returns an error when storage access fails. Malformed staged version metadata is
    /// discarded with the rest of the token because delete-undo staging is ephemeral.
    pub fn discard_all_deleted_paste_undo(db: &Database) -> Result<Vec<String>, AppError> {
        let tokens = {
            let read_txn = db.db.begin_read()?;
            let deleted_pastes = read_txn.open_table(DELETED_PASTES)?;
            let mut tokens = Vec::new();
            for row in deleted_pastes.iter()? {
                let (token_guard, _) = row?;
                tokens.push(token_guard.value().to_string());
            }
            tokens
        };
        if tokens.is_empty() {
            return Ok(Vec::new());
        }

        let write_txn = db.db.begin_write()?;
        {
            let mut deleted_pastes = write_txn.open_table(DELETED_PASTES)?;
            let mut deleted_versions_meta = write_txn.open_table(DELETED_PASTE_VERSIONS_META)?;
            let mut deleted_versions_content =
                write_txn.open_table(DELETED_PASTE_VERSIONS_CONTENT)?;
            for token in &tokens {
                let _ = remove_deleted_paste_undo_rows(
                    &mut deleted_pastes,
                    &mut deleted_versions_meta,
                    &mut deleted_versions_content,
                    token,
                )?;
            }
        }
        write_txn.commit()?;
        Ok(tokens)
    }

    /// Prune expired staged delete-undo tombstones.
    ///
    /// # Arguments
    /// - `db`: Open database handle.
    /// - `now_ms`: Current Unix timestamp in milliseconds.
    ///
    /// # Returns
    /// Tokens pruned from persistent undo staging.
    ///
    /// # Errors
    /// Returns an error when storage access fails. Malformed tombstones are pruned because
    /// delete-undo staging is ephemeral and should not block database startup.
    pub fn prune_expired_deleted_paste_undo(
        db: &Database,
        now_ms: i64,
    ) -> Result<Vec<String>, AppError> {
        let expired_tokens = {
            let read_txn = db.db.begin_read()?;
            let deleted_pastes = read_txn.open_table(DELETED_PASTES)?;
            let mut expired_tokens = Vec::new();
            for row in deleted_pastes.iter()? {
                let (token_guard, record_guard) = row?;
                let token = token_guard.value().to_string();
                let record: DeletedPasteRecord = match bincode::deserialize(record_guard.value()) {
                    Ok(record) => record,
                    Err(err) => {
                        tracing::warn!(
                            undo_token = token.as_str(),
                            "discarding unreadable staged delete-undo tombstone: {err}"
                        );
                        expired_tokens.push(token);
                        continue;
                    }
                };
                if record.expires_at_ms <= now_ms {
                    expired_tokens.push(token);
                }
            }
            expired_tokens
        };
        if expired_tokens.is_empty() {
            return Ok(Vec::new());
        }

        let write_txn = db.db.begin_write()?;
        {
            let mut deleted_pastes = write_txn.open_table(DELETED_PASTES)?;
            let mut deleted_versions_meta = write_txn.open_table(DELETED_PASTE_VERSIONS_META)?;
            let mut deleted_versions_content =
                write_txn.open_table(DELETED_PASTE_VERSIONS_CONTENT)?;
            for token in &expired_tokens {
                let _ = remove_deleted_paste_undo_rows(
                    &mut deleted_pastes,
                    &mut deleted_versions_meta,
                    &mut deleted_versions_content,
                    token,
                )?;
            }
        }
        write_txn.commit()?;
        Ok(expired_tokens)
    }

    /// Restore a staged deleted paste by undo token.
    ///
    /// If the original folder no longer exists or is being deleted, the paste is
    /// restored unfiled while preserving all other paste fields and version rows.
    ///
    /// # Arguments
    /// - `db`: Open database handle.
    /// - `undo_token`: Token emitted by a prior staged delete.
    ///
    /// # Returns
    /// `Ok(Some(paste))` when restored, `Ok(None)` when the token is absent.
    ///
    /// # Errors
    /// Returns an error when storage access fails or the paste id already exists.
    pub fn restore_deleted_paste_by_token(
        db: &Database,
        undo_token: &str,
    ) -> Result<Option<Paste>, AppError> {
        let _folder_guard = Self::acquire_folder_txn_guard(db)?;
        let now_ms = unix_timestamp_millis(SystemTime::now())?;
        let write_txn = db.db.begin_write()?;
        let restored = {
            let mut pastes = write_txn.open_table(PASTES)?;
            let mut versions_meta = write_txn.open_table(PASTE_VERSIONS_META)?;
            let mut versions_content = write_txn.open_table(PASTE_VERSIONS_CONTENT)?;
            let mut folders = write_txn.open_table(FOLDERS)?;
            let deleting = write_txn.open_table(FOLDERS_DELETING)?;
            let mut deleted_pastes = write_txn.open_table(DELETED_PASTES)?;
            let mut deleted_versions_meta = write_txn.open_table(DELETED_PASTE_VERSIONS_META)?;
            let mut deleted_versions_content =
                write_txn.open_table(DELETED_PASTE_VERSIONS_CONTENT)?;

            let Some(record_guard) = deleted_pastes.get(undo_token)? else {
                return Ok(None);
            };
            let record: DeletedPasteRecord = bincode::deserialize(record_guard.value())?;
            drop(record_guard);
            if record.expires_at_ms <= now_ms {
                let _ = remove_deleted_paste_undo_rows(
                    &mut deleted_pastes,
                    &mut deleted_versions_meta,
                    &mut deleted_versions_content,
                    undo_token,
                )?;
                None
            } else {
                let mut paste = record.paste;
                if pastes.get(paste.id.as_str())?.is_some() {
                    return Err(AppError::BadRequest(format!(
                        "Paste '{}' already exists",
                        paste.id
                    )));
                }
                move_version_history(
                    &mut deleted_versions_meta,
                    &mut deleted_versions_content,
                    undo_token,
                    &mut versions_meta,
                    &mut versions_content,
                    &paste.id,
                    |version_id_ms| {
                        AppError::StorageMessage(format!(
                            "Missing staged version content for undo token '{}' version {}",
                            undo_token, version_id_ms
                        ))
                    },
                )?;

                let folder = match paste.folder_id.as_deref() {
                    Some(folder_id) => match read_assignable_folder(&folders, &deleting, folder_id)
                    {
                        Ok(folder) => Some(folder),
                        Err(AppError::NotFound | AppError::BadRequest(_)) => {
                            paste.folder_id = None;
                            None
                        }
                        Err(err) => return Err(err),
                    },
                    None => None,
                };

                write_paste_rows(&write_txn, &mut pastes, &paste.id, None, Some(&paste))?;

                let _ = remove_deleted_paste_undo_rows(
                    &mut deleted_pastes,
                    &mut deleted_versions_meta,
                    &mut deleted_versions_content,
                    undo_token,
                )?;
                if let (Some(folder_id), Some(folder)) = (paste.folder_id.as_deref(), folder) {
                    apply_folder_count_transition(&mut folders, None, Some((folder_id, folder)))?;
                }
                Some(paste)
            }
        };

        write_txn.commit()?;
        Ok(restored)
    }
}
