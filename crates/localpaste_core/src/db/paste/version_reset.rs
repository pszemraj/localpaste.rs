//! Restore and hard-reset operations for paste version history.

use super::{deserialize_paste, prune_and_persist_version_meta, reverse_timestamp_key, PasteDb};
use crate::{
    db::{
        tables::*,
        versioning::{decode_version_meta_list, next_version_meta_for_content},
    },
    error::AppError,
    models::paste::{is_markdown_content, Paste, PasteMeta, RestoreDraft},
    validation::ensure_paste_content_size,
};
use chrono::Utc;
use redb::ReadableTable;

enum VersionAction {
    HardReset,
    Restore(Option<RestoreDraft>),
}

impl PasteDb {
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
    /// - `max_paste_size`: Byte limit for the target and unsaved draft.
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
            let mut metas = write_txn.open_table(PASTES_META)?;
            let mut updated = write_txn.open_table(PASTES_BY_UPDATED)?;
            let mut versions_meta = write_txn.open_table(PASTE_VERSIONS_META)?;
            let mut versions_content = write_txn.open_table(PASTE_VERSIONS_CONTENT)?;

            let Some(paste_guard) = pastes.get(paste_id)? else {
                return Ok(None);
            };
            let mut paste = deserialize_paste(paste_guard.value())?;
            let old_recency_key = reverse_timestamp_key(paste.updated_at);
            drop(paste_guard);

            let mut version_items = decode_version_meta_list(
                versions_meta
                    .get(paste_id)?
                    .as_ref()
                    .map(|value| value.value()),
            )?;
            let Some(target_meta) = version_items
                .iter()
                .find(|item| item.version_id_ms == version_id_ms)
                .cloned()
            else {
                return Ok(None);
            };

            let Some(content_guard) = versions_content.get((paste_id, version_id_ms))? else {
                return Ok(None);
            };
            let target_content: String = bincode::deserialize(content_guard.value())?;
            drop(content_guard);
            ensure_paste_content_size(&target_content, max_paste_size)?;

            let restored_at = Utc::now();
            match action {
                VersionAction::HardReset => {
                    // The target becomes the head. Discard it and all newer history.
                    let end =
                        version_items.partition_point(|item| item.version_id_ms >= version_id_ms);
                    for removed in version_items.drain(..end) {
                        versions_content.remove((paste_id, removed.version_id_ms))?;
                    }
                }
                VersionAction::Restore(draft) => {
                    if let Some(draft) = &draft {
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
                        let latest = version_items.first();
                        let next = next_version_meta_for_content(
                            content,
                            language,
                            manual,
                            restored_at,
                            latest,
                        );
                        if latest.is_some_and(|last| {
                            last.content_hash == next.content_hash
                                && last.language == next.language
                                && last.language_is_manual == manual
                        }) {
                            continue;
                        }
                        let bytes = bincode::serialize(content)?;
                        versions_content
                            .insert((paste_id, next.version_id_ms), bytes.as_slice())?;
                        version_items.insert(0, next);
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

            let encoded_paste = bincode::serialize(&paste)?;
            let encoded_meta = bincode::serialize(&PasteMeta::from(&paste))?;
            let new_recency_key = reverse_timestamp_key(paste.updated_at);
            pastes.insert(paste_id, encoded_paste.as_slice())?;
            metas.insert(paste_id, encoded_meta.as_slice())?;
            let _ = updated.remove((old_recency_key, paste_id))?;
            updated.insert((new_recency_key, paste_id), ())?;

            prune_and_persist_version_meta(
                &mut versions_meta,
                &mut versions_content,
                paste_id,
                &mut version_items,
                self.version_retention_limit(),
            )?;

            Some(paste)
        };

        write_txn.commit()?;
        Ok(updated_paste)
    }
}
