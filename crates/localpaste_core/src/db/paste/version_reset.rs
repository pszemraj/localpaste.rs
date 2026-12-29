//! Restore and hard-reset operations for paste version history.

use super::{
    deserialize_paste, reverse_timestamp_key, write_paste_rows, PasteDb, PasteVersionHistory,
};
use crate::{
    db::{tables::*, versioning::decode_version_meta_list},
    error::AppError,
    models::paste::{is_markdown_content, Paste, RestoreDraft},
    validation::{ensure_paste_content_size, ensure_paste_content_size_bytes},
};
use chrono::Utc;
use redb::{ReadableDatabase, ReadableTable};

enum VersionAction {
    HardReset,
    Restore(Option<RestoreDraft>),
}

impl PasteDb {
    /// Count snapshots a hard reset would remove from the current history.
    ///
    /// # Arguments
    /// - `paste_id`: Canonical paste id.
    /// - `version_id_ms`: Target historical version id.
    /// - `max_paste_size`: Maximum allowed content size for the restored head row.
    ///
    /// # Returns
    /// The count includes the target, newer snapshots, and any older snapshots
    /// that exceed retention. Returns `None` when the paste or snapshot is missing.
    ///
    /// # Errors
    /// Returns an error on storage access, deserialization, or size-limit failure.
    pub fn preview_hard_reset(
        &self,
        paste_id: &str,
        version_id_ms: u64,
        max_paste_size: usize,
    ) -> Result<Option<usize>, AppError> {
        let read_txn = self.db.begin_read()?;
        if read_txn.open_table(PASTES)?.get(paste_id)?.is_none() {
            return Ok(None);
        }
        let versions =
            decode_version_meta_list(read_txn.open_table(PASTE_VERSIONS_META)?.get(paste_id)?)?;
        let Some((index, target)) = versions
            .iter()
            .enumerate()
            .find(|(_, item)| item.version_id_ms == version_id_ms)
        else {
            return Ok(None);
        };
        let versions_content = read_txn.open_table(PASTE_VERSIONS_CONTENT)?;
        if versions_content.get((paste_id, version_id_ms))?.is_none() {
            return Ok(None);
        }
        ensure_paste_content_size_bytes(target.len, max_paste_size)?;
        let prefix = index + 1;
        let retained = (versions.len() - prefix).min(self.version_retention_limit());
        Ok(Some(versions.len() - retained))
    }

    /// Reset current paste content to a historical version and prune newer snapshots.
    ///
    /// # Arguments
    /// - `paste_id`: Canonical paste id.
    /// - `version_id_ms`: Target historical version id.
    /// - `max_paste_size`: Maximum allowed content size for the restored head row.
    ///
    /// # Returns
    /// `Ok(Some(updated))` when reset succeeds, `Ok(None)` when paste/version is missing.
    ///
    /// # Errors
    /// Returns an error when storage access or serialization fails.
    pub fn reset_hard_to_version(
        &self,
        paste_id: &str,
        version_id_ms: u64,
        max_paste_size: usize,
    ) -> Result<Option<Paste>, AppError> {
        self.apply_version(
            paste_id,
            version_id_ms,
            max_paste_size,
            VersionAction::HardReset,
        )
    }

    /// Restore content and language without truncating history.
    ///
    /// # Arguments
    /// - `paste_id`: Canonical paste id.
    /// - `version_id_ms`: Historical snapshot to restore.
    /// - `max_paste_size`: Byte limit for the target and any unsaved body changes.
    /// - `draft`: Optional editor state to archive after the saved head.
    ///
    /// # Returns
    /// The updated paste, or `None` when the paste or snapshot is missing.
    ///
    /// # Errors
    /// Returns an error on size, storage or serialization failure.
    pub fn restore_version(
        &self,
        paste_id: &str,
        version_id_ms: u64,
        max_paste_size: usize,
        draft: Option<RestoreDraft>,
    ) -> Result<Option<Paste>, AppError> {
        self.apply_version(
            paste_id,
            version_id_ms,
            max_paste_size,
            VersionAction::Restore(draft),
        )
    }

    fn apply_version(
        &self,
        paste_id: &str,
        version_id_ms: u64,
        max_paste_size: usize,
        action: VersionAction,
    ) -> Result<Option<Paste>, AppError> {
        let write_txn = self.db.begin_write()?;
        let updated_paste = {
            let mut pastes = write_txn.open_table(PASTES)?;

            let Some(paste_guard) = pastes.get(paste_id)? else {
                return Ok(None);
            };
            let mut paste = deserialize_paste(paste_guard.value())?;
            let old_recency_key = reverse_timestamp_key(paste.updated_at);
            drop(paste_guard);

            let mut history = PasteVersionHistory::open(&write_txn, paste_id)?;
            let Some((target_index, target_meta)) = history
                .versions
                .iter()
                .enumerate()
                .find(|(_, item)| item.version_id_ms == version_id_ms)
            else {
                return Ok(None);
            };
            let target_meta = target_meta.clone();

            let Some(target_content) =
                super::read_version_content(&history.contents, paste_id, version_id_ms)?
            else {
                return Ok(None);
            };
            ensure_paste_content_size(&target_content, max_paste_size)?;

            let restored_at = Utc::now();
            match action {
                VersionAction::HardReset => {
                    // The target becomes the head. Discard it and all newer history.
                    for removed in history.versions.drain(..=target_index) {
                        history.contents.remove((paste_id, removed.version_id_ms))?;
                    }
                }
                VersionAction::Restore(draft) => {
                    // The saved head can already exceed a lowered limit.
                    if let Some(draft) = draft
                        .as_ref()
                        .filter(|draft| draft.content != paste.content)
                    {
                        ensure_paste_content_size(&draft.content, max_paste_size)?;
                    }
                    // Record the saved head first, then the editor draft. Both bypass
                    // the ordinary interval. Retention runs once after both inserts.
                    let saved = (
                        paste.content.as_str(),
                        paste.language.as_deref(),
                        paste.language_is_manual,
                    );
                    let edited = draft.as_ref().map(|d| {
                        (
                            d.content.as_str(),
                            d.language.as_deref(),
                            d.language_is_manual,
                        )
                    });
                    for (content, language, manual) in std::iter::once(saved).chain(edited) {
                        if content == target_content
                            && language == target_meta.language.as_deref()
                            && manual == target_meta.language_is_manual
                        {
                            continue;
                        }
                        history.archive(content, language, manual, restored_at, None)?;
                    }
                    if let Some(draft) = draft {
                        if let Some(name) = draft.name {
                            paste.name = name;
                        }
                        if let Some(tags) = draft.tags {
                            paste.tags = tags;
                        }
                    }
                }
            }

            // Restore must replay the exact stored snapshot semantics. Reusing
            // `apply_update_request` here is incorrect because it can re-run
            // auto-detection and silently mutate `language` / `language_is_manual`
            // instead of replaying the persisted historical state.
            paste.content = target_content;
            paste.is_markdown = is_markdown_content(&paste.content);
            paste.language = target_meta.language.clone();
            paste.language_is_manual = target_meta.language_is_manual;
            paste.updated_at = restored_at;

            write_paste_rows(
                &write_txn,
                &mut pastes,
                paste_id,
                Some(old_recency_key),
                Some(&paste),
            )?;

            history.persist(self.version_retention_limit())?;

            Some(paste)
        };

        write_txn.commit()?;
        Ok(updated_paste)
    }
}
