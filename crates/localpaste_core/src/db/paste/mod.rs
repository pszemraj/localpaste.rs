//! Paste storage operations backed by redb.

mod compare;
mod helpers;
mod search;
mod version_reset;

use crate::{
    config::{paste_version_interval_secs_from_env, paste_version_retention_limit_from_env},
    db::{
        folder::read_assignable_folder,
        tables::*,
        transactions::{apply_folder_count_transition, FolderTxnGuard},
        versioning::decode_version_meta_list,
        Connection,
    },
    error::AppError,
    models::paste::*,
    naming,
    validation::ensure_paste_content_size,
};
use redb::{ReadableTable, ReadableTableMetadata, TableHandle};
use std::sync::Arc;

use self::helpers::{apply_update_request, deserialize_meta, PasteVersionHistory};

pub(crate) use self::helpers::{deserialize_paste, reverse_timestamp_key, write_paste_rows};

/// Accessor for paste-related redb tables.
#[derive(Clone)]
pub struct PasteDb {
    db: Arc<Connection>,
    version_interval_secs: Option<u64>,
    version_retention_limit: usize,
}

const DEFAULT_VERSION_LIST_LIMIT: usize = 50;
const MAX_VERSION_LIST_LIMIT: usize = 1_000;
/// Singleton key storing the persisted metadata projection schema version.
pub(crate) const META_SCHEMA_VERSION_KEY: &str = "__schema_version";
/// Current `PASTES_META` projection schema version for derived retrieval fields.
///
/// Bump this whenever the persisted `PasteMeta` projection contract changes,
/// including semantic-derived fields produced by [`PasteMeta::from`].
pub(crate) const CURRENT_PASTES_META_SCHEMA_VERSION: u64 = 43;

/// Remove the live row and its projections while the caller holds the folder guard.
///
/// # Arguments
/// - `txn` owns all changes to the folder count and paste indexes.
/// - `pastes` is the live table opened in `txn`.
/// - `id` is the storage key being removed.
/// - `paste` supplies the previous folder and timestamp for that key.
///
/// # Returns
/// Success once the removal is staged in the caller's transaction.
///
/// # Errors
/// Returns any failure to write the paste indexes or folder count.
pub(super) fn remove_active_paste(
    txn: &redb::WriteTransaction,
    pastes: &mut redb::Table<&str, &[u8]>,
    id: &str,
    paste: &Paste,
) -> Result<(), AppError> {
    if let Some(folder_id) = paste.folder_id.as_deref() {
        apply_folder_count_transition(&mut txn.open_table(FOLDERS)?, Some(folder_id), None)?;
    }
    write_paste_rows(
        txn,
        pastes,
        id,
        Some(reverse_timestamp_key(paste.updated_at)),
        None,
    )
}

impl PasteDb {
    /// Initialize paste tables if they do not exist yet.
    ///
    /// # Returns
    /// A new [`PasteDb`] accessor bound to `db`.
    ///
    /// # Errors
    /// Returns an error when redb transaction/table initialization fails.
    pub fn new(db: Arc<Connection>) -> Result<Self, AppError> {
        // Retention must be valid because an incorrect limit could permanently prune data.
        let version_interval_secs =
            paste_version_interval_secs_from_env().unwrap_or_else(|error| {
                tracing::warn!("{error}. Using the default version history policy");
                None
            });
        let version_retention_limit =
            paste_version_retention_limit_from_env().map_err(AppError::StorageMessage)?;
        let write_txn = db.begin_write()?;
        // Opening an absent table creates it empty. Invalidate the projection
        // in the same commit so even an interrupted startup must rebuild it.
        let indexes = [PASTES_META.name(), PASTES_BY_UPDATED.name()];
        if write_txn
            .list_tables()?
            .filter(|t| indexes.contains(&t.name()))
            .count()
            != indexes.len()
        {
            write_txn
                .open_table(PASTES_META_STATE)?
                .remove(META_SCHEMA_VERSION_KEY)?;
        }
        write_txn.open_table(PASTES)?;
        write_txn.open_table(PASTES_META)?;
        write_txn.open_table(PASTES_META_STATE)?;
        write_txn.open_table(PASTES_BY_UPDATED)?;
        write_txn.open_table(PASTE_VERSIONS_META)?;
        write_txn.open_table(PASTE_VERSIONS_CONTENT)?;
        write_txn.open_table(DELETED_PASTES)?;
        write_txn.open_table(DELETED_PASTE_VERSIONS_META)?;
        write_txn.open_table(DELETED_PASTE_VERSIONS_CONTENT)?;
        write_txn.commit()?;
        Ok(Self {
            db,
            version_interval_secs,
            version_retention_limit,
        })
    }

    /// Minimum interval for a regular save. Explicit intervals cover every
    /// edit. The default allows immediate archival unless the save is an insertion.
    ///
    /// # Returns
    /// Minimum elapsed seconds required between persisted snapshots.
    pub(crate) fn version_interval_secs(&self) -> u64 {
        self.version_interval_secs
            .unwrap_or(crate::constants::DEFAULT_PASTE_VERSION_INTERVAL_SECS)
    }

    /// Effective maximum number of historical snapshots retained per paste.
    ///
    /// # Returns
    /// Newest-first snapshot retention cap.
    pub(crate) fn version_retention_limit(&self) -> usize {
        self.version_retention_limit
    }

    /// Rebuild the persisted metadata projection from canonical paste rows.
    ///
    /// `PASTES_META` is derived state, so schema evolution can safely rewrite it
    /// from authoritative `PASTES` content during startup.
    ///
    /// # Returns
    /// `Ok(())` when the derived metadata projection is fully rewritten.
    ///
    /// # Errors
    /// Returns an error when storage access, encoding, or commit fails.
    pub fn rebuild_meta_index(&self) -> Result<(), AppError> {
        Self::rebuild_meta_index_for(&self.db)
    }

    /// Rebuild only derived tables before opening accessors for existing tables.
    ///
    /// # Returns
    /// Success when the indexes and schema marker have committed together.
    ///
    /// # Errors
    /// Returns an error when the transaction or projection rebuild fails.
    pub(super) fn rebuild_meta_index_for(db: &Connection) -> Result<(), AppError> {
        let write_txn = db.begin_write()?;
        let rebuilt = {
            let pastes = write_txn.open_table(PASTES)?;
            let previous = write_txn.open_table(PASTES_META)?;
            let mut metas = Vec::new();
            for item in pastes.iter()? {
                let (key, value) = item?;
                match deserialize_paste(value.value()) {
                    Ok(paste) => metas.push(PasteMeta::from(&paste)),
                    Err(error) => {
                        let id = key.value();
                        tracing::warn!(
                            paste_id = id,
                            "Could not rebuild metadata for unreadable paste: {error}"
                        );
                        if let Some(prior) = previous.get(id)? {
                            if let Ok(mut meta) = deserialize_meta(prior.value()) {
                                if meta.id == id {
                                    // Old derived fields may contain body text and cannot be recomputed.
                                    meta.derived = Default::default();
                                    metas.push(meta);
                                }
                            }
                        }
                    }
                }
            }
            metas
        };

        {
            let mut metas = write_txn.open_table(PASTES_META)?;
            let mut updated = write_txn.open_table(PASTES_BY_UPDATED)?;
            let mut meta_state = write_txn.open_table(PASTES_META_STATE)?;
            metas.retain(|_, _| false)?;
            updated.retain(|_, _| false)?;
            for meta in rebuilt {
                let encoded = bincode::serialize(&meta)?;
                metas.insert(meta.id.as_str(), encoded.as_slice())?;
                updated.insert(
                    (reverse_timestamp_key(meta.updated_at), meta.id.as_str()),
                    (),
                )?;
            }
            let encoded_version = bincode::serialize(&CURRENT_PASTES_META_SCHEMA_VERSION)?;
            meta_state.insert(META_SCHEMA_VERSION_KEY, encoded_version.as_slice())?;
        }
        write_txn.commit()?;
        Ok(())
    }

    /// Ensure the metadata projection is current without rebuilding it on every open.
    ///
    /// `PASTES_META` is derived state, so marker-less or schema-mismatched
    /// databases must rebuild once from canonical `PASTES` before they can be
    /// stamped current. That preserves upgrade correctness for derived fields.
    ///
    /// # Returns
    /// `Ok(())` when the projection is already current or has been upgraded.
    ///
    /// # Errors
    /// Returns an error when storage access, decode checks, or a required
    /// rebuild fails.
    pub fn ensure_meta_index_current(&self) -> Result<(), AppError> {
        {
            let read_txn = self.db.begin_read()?;
            if super::startup_schema::meta_index_schema_current(&read_txn)? {
                return Ok(());
            }
        }
        self.rebuild_meta_index()
    }

    /// Insert a new paste row and derived metadata/index rows atomically.
    ///
    /// This API only supports unfiled inserts. Use
    /// [`crate::db::TransactionOps::create_paste_with_folder`] for foldered pastes.
    ///
    /// # Arguments
    /// - `paste`: Paste row to persist.
    ///
    /// # Returns
    /// `Ok(())` when insert commits.
    ///
    /// # Errors
    /// Returns an error when serialization fails, id already exists, or storage
    /// operations fail.
    pub fn create(&self, paste: &Paste) -> Result<(), AppError> {
        if paste.folder_id.is_some() {
            return Err(AppError::BadRequest(
                "Direct folder assignment via PasteDb::create is not allowed; use TransactionOps::create_paste_with_folder".into(),
            ));
        }
        let write_txn = self.db.begin_write()?;
        write_paste_rows(
            &write_txn,
            &mut write_txn.open_table(PASTES)?,
            &paste.id,
            None,
            Some(paste),
        )?;
        write_txn.commit()?;
        Ok(())
    }

    /// Fetch a paste by id.
    ///
    /// # Returns
    /// `Ok(Some(paste))` when found, `Ok(None)` when missing.
    ///
    /// # Errors
    /// Returns an error when storage access or deserialization fails.
    pub fn get(&self, id: &str) -> Result<Option<Paste>, AppError> {
        let read_txn = self.db.begin_read()?;
        let pastes = read_txn.open_table(PASTES)?;
        match pastes.get(id)? {
            Some(value) => Ok(Some(deserialize_paste(value.value())?)),
            None => Ok(None),
        }
    }

    /// Update a paste and any affected folder counts in one transaction.
    ///
    /// # Arguments
    /// - `id`: Paste id to update.
    /// - `update`: Patch fields. An explicit folder must agree with the move.
    /// - `folder_move`: Guard and destination for a move, with `None` as the
    ///   destination for Unfiled. Omit the move to keep the current folder.
    ///
    /// # Returns
    /// `Ok(Some(paste))` when updated, `Ok(None)` when missing.
    ///
    /// # Errors
    /// Returns an error for invalid folder assignments or storage failures.
    pub fn update(
        &self,
        id: &str,
        mut update: UpdatePasteRequest,
        folder_move: Option<(&FolderTxnGuard<'_>, Option<&str>)>,
    ) -> Result<Option<Paste>, AppError> {
        if let Some(requested) = update.folder_id.take() {
            let Some((_, destination)) = folder_move else {
                return Err(AppError::BadRequest(
                    "Folder updates require a folder transaction guard".into(),
                ));
            };
            let requested = (!requested.is_empty()).then_some(requested.as_str());
            if requested != destination {
                return Err(AppError::BadRequest(format!(
                    "Move new_folder_id {destination:?} does not match update_req.folder_id {requested:?}"
                )));
            }
        }
        let write_txn = self.db.begin_write()?;
        let paste = {
            let mut pastes = write_txn.open_table(PASTES)?;
            let Some(old_guard) = pastes.get(id)? else {
                return Ok(None);
            };
            let mut paste = deserialize_paste(old_guard.value())?;
            let old_recency_key = reverse_timestamp_key(paste.updated_at);
            drop(old_guard);

            if let Some((_, destination)) =
                folder_move.filter(|(_, id)| paste.folder_id.as_deref() != *id)
            {
                let mut folders = write_txn.open_table(FOLDERS)?;
                let deleting = write_txn.open_table(FOLDERS_DELETING)?;
                let target = destination
                    .map(|id| read_assignable_folder(&folders, &deleting, id).map(|row| (id, row)))
                    .transpose()?;
                apply_folder_count_transition(&mut folders, paste.folder_id.as_deref(), target)?;
                paste.folder_id = destination.map(str::to_owned);
            }
            self.apply_patch_and_archive(&write_txn, id, &mut paste, update)?;
            write_paste_rows(
                &write_txn,
                &mut pastes,
                id,
                Some(old_recency_key),
                Some(&paste),
            )?;
            paste
        };
        write_txn.commit()?;
        Ok(Some(paste))
    }

    /// Apply a patch and retain any new historical snapshot in the same write transaction.
    ///
    /// # Arguments
    /// - `txn`: Open write transaction.
    /// - `id`: Canonical paste id.
    /// - `paste`: Mutable working copy of the stored paste.
    /// - `update`: Patch to apply.
    ///
    /// # Returns
    /// `Ok(())` after applying the patch and retaining history.
    ///
    /// # Errors
    /// Returns an error when version rows cannot be opened, decoded or written.
    fn apply_patch_and_archive(
        &self,
        txn: &redb::WriteTransaction,
        id: &str,
        paste: &mut Paste,
        update: UpdatePasteRequest,
    ) -> Result<(), AppError> {
        let mut history = PasteVersionHistory::open(txn, id)?;
        let mut dirty = false;
        if let Some((content, language, manual)) = apply_update_request(paste, update) {
            let interval = if self.version_interval_secs.is_none()
                && super::versioning::is_insertion(&content, &paste.content)
            {
                5 * 60
            } else {
                self.version_interval_secs()
            };
            dirty = history.archive(
                &content,
                language.as_deref(),
                manual,
                paste.updated_at,
                Some(interval),
            )?;
        }
        if dirty || history.versions.len() > self.version_retention_limit() {
            history.persist(self.version_retention_limit())?;
        }
        Ok(())
    }

    /// Delete a paste by id.
    ///
    /// # Arguments
    /// - `id`: Canonical paste id.
    /// - `folder_guard`: Required for deletion of a foldered paste.
    ///
    /// # Returns
    /// `true` when a row was deleted, otherwise `false`.
    ///
    /// # Errors
    /// Returns an error when a foldered paste lacks a guard or storage fails.
    pub fn delete(
        &self,
        id: &str,
        folder_guard: Option<&FolderTxnGuard<'_>>,
    ) -> Result<bool, AppError> {
        let write_txn = self.db.begin_write()?;
        {
            let mut pastes = write_txn.open_table(PASTES)?;
            let Some(guard) = pastes.get(id)? else {
                return Ok(false);
            };
            let paste = deserialize_paste(guard.value())?;
            drop(guard);
            if paste.folder_id.is_some() && folder_guard.is_none() {
                return Err(AppError::BadRequest(
                    "Deleting a foldered paste requires a folder transaction guard".to_owned(),
                ));
            }
            remove_active_paste(&write_txn, &mut pastes, id, &paste)?;
            PasteVersionHistory::open(&write_txn, id)?.persist(0)?;
        }
        write_txn.commit()?;
        Ok(true)
    }

    /// List persisted historical versions for a paste, newest first.
    ///
    /// # Arguments
    /// - `paste_id`: Canonical paste id.
    /// - `limit`: Optional row limit (clamped to internal max).
    ///
    /// # Returns
    /// `Ok(Some(items))` for an existing paste, `Ok(None)` when the paste does not exist.
    ///
    /// # Errors
    /// Returns an error when storage access or deserialization fails.
    pub fn list_versions(
        &self,
        paste_id: &str,
        limit: Option<usize>,
    ) -> Result<Option<Vec<VersionMeta>>, AppError> {
        let limit = limit
            .unwrap_or(DEFAULT_VERSION_LIST_LIMIT)
            .min(MAX_VERSION_LIST_LIMIT);

        let read_txn = self.db.begin_read()?;
        let pastes = read_txn.open_table(PASTES)?;
        if pastes.get(paste_id)?.is_none() {
            return Ok(None);
        }
        if limit == 0 {
            return Ok(Some(Vec::new()));
        }
        let items =
            decode_version_meta_list(read_txn.open_table(PASTE_VERSIONS_META)?.get(paste_id)?)?;
        Ok(Some(items.into_iter().take(limit).collect()))
    }

    /// Load a single persisted historical version snapshot for a paste.
    ///
    /// # Arguments
    /// - `paste_id`: Canonical paste id.
    /// - `version_id_ms`: Historical version id.
    ///
    /// # Returns
    /// `Ok(Some(snapshot))` when found, `Ok(None)` when paste/version is missing.
    ///
    /// # Errors
    /// Returns an error when storage access or deserialization fails.
    pub fn get_version(
        &self,
        paste_id: &str,
        version_id_ms: u64,
    ) -> Result<Option<VersionSnapshot>, AppError> {
        let read_txn = self.db.begin_read()?;
        let pastes = read_txn.open_table(PASTES)?;
        if pastes.get(paste_id)?.is_none() {
            return Ok(None);
        }

        let Some(meta) =
            decode_version_meta_list(read_txn.open_table(PASTE_VERSIONS_META)?.get(paste_id)?)?
                .into_iter()
                .find(|item| item.version_id_ms == version_id_ms)
        else {
            return Ok(None);
        };

        let Some(content) = read_version_content(
            &read_txn.open_table(PASTE_VERSIONS_CONTENT)?,
            paste_id,
            version_id_ms,
        )?
        else {
            return Ok(None);
        };
        Ok(Some(VersionSnapshot {
            paste_id: paste_id.to_string(),
            version_id_ms: meta.version_id_ms,
            created_at: meta.created_at,
            content_hash: meta.content_hash,
            len: meta.len,
            language: meta.language,
            language_is_manual: meta.language_is_manual,
            content,
        }))
    }

    /// Create a new paste from a historical version snapshot.
    ///
    /// # Arguments
    /// - `paste_id`: Source paste id.
    /// - `version_id_ms`: Source historical version id.
    /// - `max_paste_size`: Maximum allowed content size for the new duplicate row.
    /// - `name`: Optional explicit name for the duplicate.
    ///
    /// # Returns
    /// `Ok(Some(paste))` when source version exists, `Ok(None)` when missing.
    ///
    /// # Errors
    /// Returns an error when storage access or insert fails.
    pub fn duplicate_from_version(
        &self,
        paste_id: &str,
        version_id_ms: u64,
        max_paste_size: usize,
        name: Option<String>,
    ) -> Result<Option<Paste>, AppError> {
        let Some(snapshot) = self.get_version(paste_id, version_id_ms)? else {
            return Ok(None);
        };
        ensure_paste_content_size(&snapshot.content, max_paste_size)?;
        let duplicate_name = name
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(naming::generate_name);
        let duplicate = Paste::new_with_language(
            snapshot.content,
            duplicate_name,
            snapshot.language,
            snapshot.language_is_manual,
        );
        self.create(&duplicate)?;
        Ok(Some(duplicate))
    }

    /// Return up to `limit` canonical paste ids, optionally filtered by folder.
    ///
    /// # Arguments
    /// - `limit`: Maximum ids to return.
    /// - `folder_id`: Optional folder filter.
    ///
    /// # Returns
    /// Up to `limit` canonical paste ids.
    ///
    /// Order is based on canonical key iteration and is intentionally not a recency
    /// sort. This helper is used by destructive maintenance paths that must walk
    /// canonical rows directly even if derived metadata/index tables drift.
    ///
    /// # Errors
    /// Returns an error when storage access or deserialization fails.
    pub fn list_canonical_ids_batch(
        &self,
        limit: usize,
        folder_id: Option<&str>,
    ) -> Result<Vec<String>, AppError> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let read_txn = self.db.begin_read()?;
        let pastes_table = read_txn.open_table(PASTES)?;
        let mut ids = Vec::with_capacity(limit);

        for item in pastes_table.iter()? {
            let (_, value) = item?;
            let paste = deserialize_paste(value.value())?;
            if let Some(fid) = folder_id {
                if paste.folder_id.as_deref() != Some(fid) {
                    continue;
                }
            }
            ids.push(paste.id);
            if ids.len() >= limit {
                break;
            }
        }

        Ok(ids)
    }

    /// Scan canonical paste ids and folder assignments without deriving metadata.
    ///
    /// # Arguments
    /// - `trust_unreadable_metadata`: Use a matching persisted folder assignment when the body cannot be decoded.
    /// - `on_paste`: Visit each paste id and its known assignment.
    ///
    /// # Returns
    /// `Ok(())` when scan completes.
    ///
    /// # Errors
    /// Returns an error when storage access, deserialization, or callback execution fails.
    pub(crate) fn scan_canonical_paste_folders<F>(
        &self,
        trust_unreadable_metadata: bool,
        mut on_paste: F,
    ) -> Result<(), AppError>
    where
        F: FnMut(&str, Option<&str>) -> Result<(), AppError>,
    {
        let read_txn = self.db.begin_read()?;
        let pastes_table = read_txn.open_table(PASTES)?;
        for item in pastes_table.iter()? {
            let (key, value) = item?;
            let id = key.value();
            let folder_id = match helpers::folder_assignment(value.value()) {
                Ok(folder) => {
                    on_paste(id, folder)?;
                    continue;
                }
                Err(error) if trust_unreadable_metadata => {
                    let meta_table = read_txn.open_table(PASTES_META)?;
                    let meta = meta_table.get(id)?.and_then(|row| {
                        deserialize_meta(row.value())
                            .ok()
                            .filter(|meta| meta.id == id)
                    });
                    let Some(meta) = meta else {
                        return Err(error.into());
                    };
                    tracing::warn!(
                        paste_id = id,
                        "Using last indexed assignment for unreadable paste: {error}"
                    );
                    meta.folder_id
                }
                Err(error) => return Err(error.into()),
            };
            on_paste(id, folder_id.as_deref())?;
        }
        Ok(())
    }

    /// List paste metadata using the recency index.
    ///
    /// # Arguments
    /// - `limit`: Maximum rows to return; `usize::MAX` lists every row.
    /// - `folder_id`: Optional folder filter.
    ///
    /// # Returns
    /// Up to `limit` metadata rows in index order, newest first.
    ///
    /// # Errors
    /// Returns an error when storage access or deserialization fails.
    pub fn list_meta(
        &self,
        limit: usize,
        folder_id: Option<String>,
    ) -> Result<Vec<PasteMeta>, AppError> {
        self.list_meta_after(limit, folder_id, None)
    }

    /// List metadata after an exclusive cursor in newest-first index order.
    ///
    /// The cursor is the last visible row's nonnegative update time in milliseconds
    /// and its ID. The ID breaks ties when multiple rows share one timestamp.
    ///
    /// # Arguments
    /// - `limit`: Maximum rows to return.
    /// - `folder_id`: Optional folder filter.
    /// - `cursor`: Last visible row from the previous page, if any.
    ///
    /// # Returns
    /// Up to `limit` matching metadata rows.
    ///
    /// # Errors
    /// Returns an error when storage access or deserialization fails.
    pub fn list_meta_after(
        &self,
        limit: usize,
        folder_id: Option<String>,
        cursor: Option<(u64, &str)>,
    ) -> Result<Vec<PasteMeta>, AppError> {
        use std::ops::Bound::{Excluded, Unbounded};

        if limit == 0 {
            return Ok(Vec::new());
        }

        let read_txn = self.db.begin_read()?;
        let updated_table = read_txn.open_table(PASTES_BY_UPDATED)?;
        let meta_table = read_txn.open_table(PASTES_META)?;

        // The index length bounds the allocation, so an unbounded `limit` is safe.
        let indexed = usize::try_from(updated_table.len()?).unwrap_or(usize::MAX);
        let mut metas = Vec::with_capacity(limit.min(indexed));
        let start = cursor.map_or(Unbounded, |(millis, id)| Excluded((u64::MAX - millis, id)));
        for item in updated_table.range((start, Unbounded))? {
            let (key, _) = item?;
            let (_, paste_id) = key.value();
            let Some(meta_guard) = meta_table.get(paste_id)? else {
                continue;
            };
            let meta = deserialize_meta(meta_guard.value())?;
            if let Some(ref fid) = folder_id {
                if meta.folder_id.as_ref() != Some(fid) {
                    continue;
                }
            }
            metas.push(meta);
            if metas.len() >= limit {
                break;
            }
        }

        Ok(metas)
    }
}

fn read_version_content(
    contents: &impl ReadableTable<(&'static str, u64), &'static [u8]>,
    paste_id: &str,
    version_id_ms: u64,
) -> Result<Option<String>, AppError> {
    contents
        .get((paste_id, version_id_ms))?
        .map(|value| bincode::deserialize(value.value()).map_err(AppError::from))
        .transpose()
}

#[cfg(test)]
mod search_tests;
#[cfg(test)]
mod tests;
