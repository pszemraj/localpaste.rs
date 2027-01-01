//! Move an unambiguous cache store on writer startup. Discovery never writes.

#[cfg(not(windows))]
use super::default_store::{cache_store, has_staged_copy, persistent_store};
use super::Config;
use crate::db::{
    backup::BackupManager, lock, looks_like_legacy_sled_layout, tables::REDB_FILE_NAME,
};
use crate::{AppError, Database};
use std::{path::Path, sync::Arc};

impl Config {
    #[cfg(not(windows))]
    fn uses_cache_default(&self) -> bool {
        self.uses_default(&cache_store()) && Path::new(&self.db_path) != persistent_store()
    }

    #[cfg(not(windows))]
    fn uses_default(&self, path: &Path) -> bool {
        std::env::var("DB_PATH").map_or(true, |path| path.trim().is_empty())
            && Path::new(&self.db_path) == path
    }

    /// Open the configured store and update its path after a successful default-store move.
    ///
    /// # Returns
    /// The active database with its writer lock held.
    ///
    /// # Errors
    /// Returns an error if ownership, store selection or startup fails.
    pub fn open_database(&mut self) -> Result<Database, AppError> {
        self.open_database_with_status().map(|(db, _)| db)
    }

    /// Open the selected store and take the configured startup backup.
    ///
    /// A backup failure is logged and the open store remains available.
    ///
    /// # Returns
    /// The open database after any configured backup attempt.
    ///
    /// # Errors
    /// Returns an error if ownership, store selection or startup fails.
    pub fn open_runtime_database(&mut self) -> Result<Database, AppError> {
        let (database, existed) = self.open_database_with_status()?;
        if self.auto_backup && existed {
            let result = database
                .backup_manager()
                .and_then(|manager| manager.create_backup(&database.db));
            if let Err(error) = result {
                tracing::warn!("Failed to create startup backup: {error}");
            }
        }
        Ok(database)
    }

    /// Open the selected database and report whether it existed before startup.
    ///
    /// # Returns
    /// The locked database and a flag that includes stores opened through migration.
    ///
    /// # Errors
    /// Returns an error if ownership, store selection or startup fails.
    pub fn open_database_with_status(&mut self) -> Result<(Database, bool), AppError> {
        #[cfg(not(windows))]
        if self.uses_cache_default() {
            return move_store::open_cache_store(self).map(|db| (db, true));
        }
        #[cfg(not(windows))]
        if self.uses_default(&persistent_store()) && has_staged_copy(Path::new(&self.db_path))? {
            return move_store::resume_prepared_move(&self.db_path).map(|db| (db, true));
        }
        Database::open_or_create(&self.db_path, || {
            #[cfg(not(windows))]
            if self.uses_default(&persistent_store()) {
                // Recheck under the destination lock before creating a fresh database.
                let selected =
                    super::default_store::default_db_path().map_err(AppError::StorageMessage)?;
                if selected != self.db_path || has_staged_copy(Path::new(&self.db_path))? {
                    return Err(AppError::StorageMessage(
                        "The selected default store changed. Retry startup.".into(),
                    ));
                }
            }
            Ok(())
        })
    }

    /// Back up the selected store in place without starting a migration.
    ///
    /// # Returns
    /// The new backup path, or `None` if no store exists.
    ///
    /// # Errors
    /// Fails if the selected store moved, is locked or cannot be backed up.
    pub fn backup_database(&self) -> Result<Option<String>, AppError> {
        let dir = Path::new(&self.db_path);
        if !dir.join(REDB_FILE_NAME).is_file() {
            if dir.is_dir() && looks_like_legacy_sled_layout(dir)? {
                return Err(AppError::StorageMessage(format!(
                    "Detected legacy sled database files in '{}'. Backup mode requires {REDB_FILE_NAME}.",
                    dir.display()
                )));
            }
            // Discovery selects the cache only if it contains an existing store.
            #[cfg(not(windows))]
            if self.uses_cache_default() {
                return Err(AppError::StorageMessage(
                    "The cache database moved before backup. Retry with the active store.".into(),
                ));
            }
            #[cfg(not(windows))]
            if self.uses_default(&persistent_store()) && has_staged_copy(dir)? {
                return Err(AppError::StorageMessage(
                    "Start LocalPaste to finish the pending default database migration before backup.".into(),
                ));
            }
            return Ok(None);
        }
        let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(&self.db_path)?);
        let manager = BackupManager::from_env(&guard)?;
        // Migration may have retired the file between discovery and locking.
        let db = Database::open_locked(guard)?;
        manager.create_backup(&db.db).map(Some)
    }
}

#[cfg(not(windows))]
mod move_store {
    use super::super::default_store::{
        default_db_path, has_store, migration_file, path_string, same_migration_file,
        MIGRATION_COPY, MIGRATION_SOURCE, RECOVERY,
    };
    use super::*;
    use crate::db::tables::PASTES;
    use redb::{ReadOnlyDatabase, ReadableDatabase};
    use std::{fs, io::ErrorKind};
    use tempfile::TempPath;

    fn storage(err: impl std::fmt::Display) -> AppError {
        AppError::StorageMessage(format!("Default database migration failed: {err}"))
    }

    /// Keep both owner locks until the original is retired and its copy is published.
    ///
    /// # Arguments
    /// - `config`: The cache store selected by discovery.
    ///
    /// # Returns
    /// The migrated database or the original store if staging was unavailable.
    ///
    /// # Errors
    /// Returns an error if the active store is ambiguous or cannot be opened.
    pub(super) fn open_cache_store(config: &mut Config) -> Result<Database, AppError> {
        let old = Path::new(&config.db_path);
        let original = old.join(REDB_FILE_NAME);
        let recovery = old.join(RECOVERY);
        let old_guard = Arc::new(lock::acquire_owner_lock_for_lifetime(&config.db_path)?);
        // Another writer could have finished migrating since discovery.
        let selected = default_db_path().map_err(AppError::StorageMessage)?;
        if selected != config.db_path {
            config.db_path = selected;
            drop(old_guard);
            return config.open_database();
        }
        if !original.is_file() {
            return Err(storage(format!(
                "No readable redb file at '{}'. Check DB_PATH. Legacy sled data needs a separate conversion.",
                original.display()
            )));
        }
        let target = persistent_store();
        let target_path = path_string(target.clone()).map_err(storage)?;
        let fallback = |err: AppError| {
            // Never resume writing the original if a second store appeared.
            if default_db_path().map_err(storage)? != config.db_path {
                return Err(storage(format!("{err}. Set DB_PATH to choose a store.")));
            }
            let db = Database::open_locked(old_guard).map_err(|opening| {
                AppError::StorageMessage(format!(
                    "{err}. Could not continue with '{}': {opening}",
                    original.display()
                ))
            })?;
            tracing::warn!("{err}. Continuing with '{}'", original.display());
            Ok(db)
        };
        if original.is_symlink()
            || looks_like_legacy_sled_layout(old)?
            || fs::symlink_metadata(&recovery).is_ok()
        {
            return fallback(storage("Cache layout requires a manual move"));
        }
        if let Err(err) = fs::create_dir_all(&target) {
            return fallback(storage(err));
        }
        let guard = match lock::acquire_owner_lock_for_lifetime(&target_path) {
            Ok(guard) => Arc::new(guard),
            Err(err) => {
                // A writer could hold any existing lock file. Fall back only if
                // creating the lock failed and we can confirm there is no file.
                let lock_absent = fs::symlink_metadata(lock::owner_lock_path(&target_path))
                    .is_err_and(|lookup| lookup.kind() == ErrorKind::NotFound);
                return if lock_absent { fallback(err) } else { Err(err) };
            }
        };
        if default_db_path().map_err(storage)? != config.db_path
            || has_store(&target).map_err(storage)?
        {
            return Err(storage(
                "Destination already contains a database. Set DB_PATH to choose a store.",
            ));
        }
        // Reclaim staging only after verifying the original with redb's
        // read-only lock. A normal write-open can repair the source in place.
        let source = fs::File::open(&original).map_err(storage)?;
        let source_meta = source.metadata().map_err(storage)?;
        let opened = std::panic::catch_unwind(|| ReadOnlyDatabase::open(&original));
        let needs_repair = matches!(opened, Ok(Err(redb::DatabaseError::RepairAborted)));
        let reader = opened.ok().and_then(Result::ok);
        let mut previous = None;
        if let Some(reader) = &reader {
            reader.begin_read()?.open_table(PASTES)?;
        } else {
            // An interrupted writer can leave a file that needs redb recovery.
            // Lock it against all writers and do recovery only in its copy.
            source.try_lock().map_err(|err| {
                storage(format!("Could not lock '{}': {err}", original.display()))
            })?;
            previous = migration_file(&target.join(MIGRATION_COPY)).map_err(storage)?;
            if previous.is_some() && !needs_repair {
                return Err(storage(format!(
                    "Cannot verify the cache database read-only. Keep '{}' and open the cache with DB_PATH='{}' to recover it before retrying migration.",
                    target.join(MIGRATION_COPY).display(),
                    old.display()
                )));
            }
        }
        if !same_migration_file(&source_meta, &original) {
            return Err(storage("Cache database changed before staging"));
        }
        if let Err(error) = crate::db::restrict_database_file_permissions(&source) {
            drop((reader, source));
            return fallback(storage(format!(
                "Could not protect cache database permissions: {error}"
            )));
        }
        let pin = old.join(MIGRATION_SOURCE);
        if !pin.try_exists().map_err(storage)? {
            // A same-directory link pins the inode even if a cache cleaner removes
            // data.redb. Never create a new link to legitimize an unrecognized copy.
            if has_staged_copy(&target)? {
                return Err(storage("Cache source disappeared while staging"));
            }
            if let Err(err) = fs::hard_link(&original, &pin) {
                // Some filesystems deny hard links even in writable directories.
                // A read-only cache still cannot retire the original safely.
                if err.kind() == ErrorKind::Unsupported
                    || (err.kind() == ErrorKind::PermissionDenied
                        && tempfile::tempfile_in(old).is_ok())
                {
                    drop((reader, source));
                    return fallback(storage(err));
                }
                return Err(storage(format!(
                    "Could not retire '{}': {err}",
                    original.display()
                )));
            }
            sync_directory(old)?;
        }
        if !same_migration_file(&source_meta, &pin) || !same_migration_file(&source_meta, &original)
        {
            return Err(storage("Cache database changed before staging"));
        }
        // When the source needs crash recovery, keep the last complete copy
        // until redb has verified a fresh one with any intervening commits.
        let staged = reclaim_staging(&target, reader.is_some())
            .and_then(|()| stage_copy(&pin, &target, previous.as_ref()));
        if let Err(err) = staged {
            if previous.is_some() {
                return Err(err);
            }
            drop((reader, source));
            return fallback(err);
        }
        // Startup repair can be slow or fail. Keep the original active until
        // this copy has been fully opened and checked.
        let db = match open_staged_copy(&target_path, Arc::clone(&guard)) {
            Ok(db) => db,
            Err(error)
                if error.is_out_of_space()
                    && reader.is_some()
                    && same_migration_file(&source_meta, &original)
                    && same_migration_file(&source_meta, &pin) =>
            {
                // The original still contains every committed change. Free the
                // failed copy's space before trying to open the original.
                fs::remove_file(target.join(MIGRATION_COPY)).map_err(storage)?;
                sync_directory(&target)?;
                drop((reader, source));
                return fallback(error);
            }
            Err(error) => return Err(error),
        };
        if !same_migration_file(&source_meta, &original) {
            return Err(storage("Cache database changed before retirement"));
        }
        retire_original(&original, &recovery)?;
        publish_copy(&target)?;
        db.mark_open_published();
        tracing::info!(
            "Moved default store to '{target_path}'. Recovery copy: '{}'",
            recovery.display()
        );
        drop(fallback);
        config.db_path = target_path;
        Ok(db)
    }

    /// Partial attempts are disposable. Only a readable original supersedes a complete copy.
    fn reclaim_staging(target: &Path, source_readable: bool) -> Result<(), AppError> {
        if source_readable && has_staged_copy(target)? {
            fs::remove_file(target.join(MIGRATION_COPY)).map_err(storage)?;
        }
        for entry in target.read_dir().map_err(storage)? {
            let entry = entry.map_err(storage)?;
            let name = entry.file_name();
            let owned_name = name
                .to_str()
                .and_then(|name| name.strip_prefix(".localpaste-migration-"))
                .is_some_and(|suffix| {
                    suffix.len() == 6 && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
                });
            if !owned_name || !entry.file_type().map_err(storage)?.is_dir() {
                continue;
            }
            let dir = entry.path();
            let mut files = dir.read_dir().map_err(storage)?;
            if let Some(file) = files.next().transpose().map_err(storage)? {
                if files.next().is_some()
                    || file.file_name() != REDB_FILE_NAME
                    || !file.file_type().map_err(storage)?.is_file()
                {
                    continue;
                }
                fs::remove_file(file.path()).map_err(storage)?;
            }
            fs::remove_dir(dir).map_err(storage)?;
        }
        sync_directory(target)
    }

    /// Resume a move interrupted between retiring the cache and publishing its copy.
    ///
    /// # Returns
    /// The migrated database under its owner lock.
    ///
    /// # Errors
    /// Returns an error if ownership, store selection, publication or startup fails.
    pub(super) fn resume_prepared_move(target_path: &str) -> Result<Database, AppError> {
        let cache = cache_store();
        let cache_path = path_string(cache.clone()).map_err(storage)?;
        let cache_guard = lock::acquire_owner_lock_for_lifetime(&cache_path)?;
        let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(target_path)?);
        let target = Path::new(target_path);
        let selected = default_db_path().map_err(AppError::StorageMessage)?;
        if selected != target_path {
            return Err(storage(
                "The selected default store changed. Retry startup.",
            ));
        }
        if has_staged_copy(target)? {
            // The first writer could have stopped immediately after the rename.
            finish_retirement(&cache)?;
            publish_copy(target)?;
            tracing::info!("Resumed default store move to '{target_path}'");
        }
        drop(cache_guard);
        Database::open_locked(guard)
    }

    /// Validate and sync the copy before making its persistent staging name visible.
    ///
    /// # Arguments
    /// - `original`: File in the locked cache directory.
    /// - `target`: Locked destination directory.
    /// - `previous`: Complete staging file held during crash recovery, if any.
    ///
    /// # Returns
    /// Success once a copy is published to the staging path.
    ///
    /// # Errors
    /// Returns an error if the copy cannot be validated, synced or staged.
    pub(super) fn stage_copy(
        original: &Path,
        target: &Path,
        previous: Option<&fs::Metadata>,
    ) -> Result<(), AppError> {
        let prepared = target.join(MIGRATION_COPY);
        let staging = tempfile::Builder::new()
            .prefix(".localpaste-migration-")
            .tempdir_in(target)
            .map_err(storage)?;
        let staged = TempPath::from_path(staging.path().join(REDB_FILE_NAME));
        fs::copy(original, &staged).map_err(storage)?;
        {
            let db = crate::db::open_existing_redb(&staged)?;
            db.begin_read()?.open_table(PASTES)?;
        }
        fs::File::open(&staged)
            .and_then(|file| file.sync_all())
            .map_err(storage)?;
        if let Some(previous) = previous {
            if !same_migration_file(previous, &prepared) {
                return Err(storage("Staged database changed during recovery"));
            }
            staged.persist(prepared).map_err(storage)?;
        } else {
            staged.persist_noclobber(prepared).map_err(storage)?;
        }
        sync_directory(target)
    }

    /// Finish startup repairs and sync them before retiring the original database.
    ///
    /// # Arguments
    /// - `target_path`: Destination directory containing the staged copy.
    /// - `guard`: Owner lock for the destination directory.
    ///
    /// # Returns
    /// An open database backed by the repaired copy. Its file descriptor stays
    /// valid when the staging name moves to the final database path.
    ///
    /// # Errors
    /// Returns an error when the copy cannot be opened, repaired or synced.
    pub(super) fn open_staged_copy(
        target_path: &str,
        guard: Arc<lock::OwnerLockGuard>,
    ) -> Result<Database, AppError> {
        let staged = Path::new(target_path).join(MIGRATION_COPY);
        let db = Database::open_staged_migration(&staged, guard)?;
        fs::File::open(&staged)
            .and_then(|file| file.sync_all())
            .map_err(|error| {
                AppError::storage_io(format_args!("Could not sync '{}'", staged.display()), error)
            })?;
        Ok(db)
    }

    /// Retire the cache only once a validated copy is durable in the destination.
    ///
    /// # Arguments
    /// - `original`: Active cache database file.
    /// - `recovery`: Unused recovery path in the same locked directory.
    ///
    /// # Returns
    /// Success once the source directory has been synced.
    ///
    /// # Errors
    /// Returns an error when renaming the original file or syncing its directory fails.
    ///
    /// # Panics
    /// Panics if `original` has no containing directory.
    pub(super) fn retire_original(original: &Path, recovery: &Path) -> Result<(), AppError> {
        fs::rename(original, recovery)
            .map_err(|err| storage(format!("Could not retire '{}': {err}", original.display())))?;
        finish_retirement(original.parent().expect("cache path has a directory"))
    }

    fn finish_retirement(cache: &Path) -> Result<(), AppError> {
        let source = cache.join(MIGRATION_SOURCE);
        if source
            .symlink_metadata()
            .is_ok_and(|pin| same_migration_file(&pin, &cache.join(RECOVERY)))
        {
            fs::remove_file(source).map_err(storage)?;
        }
        sync_directory(cache)
    }

    /// Publish without replacing a different database or deleting a copy on failure.
    fn publish_copy(target: &Path) -> Result<(), AppError> {
        let staged = target.join(MIGRATION_COPY);
        let published = target.join(REDB_FILE_NAME);
        let metadata = staged.symlink_metadata().map_err(storage)?;
        let mut prepared = TempPath::from_path(&staged);
        prepared.disable_cleanup(true);
        if let Err(err) = prepared.persist_noclobber(&published) {
            // Filesystems without no-replace rename use a link followed by
            // unlink. An interruption between them can leave the two names.
            if err.error.kind() != ErrorKind::AlreadyExists
                || !same_migration_file(&metadata, &published)
            {
                return Err(storage(format!(
                    "Could not publish '{}': {err}",
                    published.display()
                )));
            }
        }
        sync_directory(target)?;
        if let Err(err) = fs::remove_file(&staged) {
            if err.kind() != ErrorKind::NotFound {
                tracing::warn!(
                    "Could not remove migration staging name '{}': {err}",
                    staged.display()
                );
            }
        }
        Ok(())
    }

    /// Persist the preceding rename or publication on the directory.
    fn sync_directory(dir: &Path) -> Result<(), AppError> {
        fs::File::open(dir)
            .and_then(|file| file.sync_all())
            .map_err(|err| storage(format!("Could not sync '{}': {err}", dir.display())))
    }
}

#[cfg(all(test, unix))]
mod tests;
