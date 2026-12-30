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
        default_db_path, has_store, path_string, same_migration_file, MIGRATION_COPY,
        MIGRATION_SOURCE, RECOVERY,
    };
    use super::*;
    use crate::db::tables::PASTES;
    use redb::ReadableDatabase;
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
            tracing::warn!("{err}. Continuing with '{}'", original.display());
            Database::open_locked(old_guard)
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
        // Match redb's file lock through retirement. A hard link in another
        // DB_PATH shares this file but has a separate directory owner lock.
        let source = fs::File::open(&original).map_err(storage)?;
        source
            .try_lock()
            .map_err(|err| storage(format!("Could not lock '{}': {err}", original.display())))?;
        if !old.join(MIGRATION_SOURCE).try_exists().map_err(storage)? {
            // A same-directory link pins the inode even if a cache cleaner removes
            // data.redb. Never create a new link to legitimize an unrecognized copy.
            if has_staged_copy(&target)? {
                return Err(storage("Cache source disappeared while staging"));
            }
            if let Err(err) = fs::hard_link(&original, old.join(MIGRATION_SOURCE)) {
                // Some filesystems deny hard links even in writable directories.
                // A read-only cache still cannot retire the original safely.
                if err.kind() == ErrorKind::Unsupported
                    || (err.kind() == ErrorKind::PermissionDenied
                        && tempfile::tempfile_in(old).is_ok())
                {
                    drop(source);
                    return fallback(storage(err));
                }
                return Err(storage(format!(
                    "Could not retire '{}': {err}",
                    original.display()
                )));
            }
            sync_directory(old)?;
        }
        if let Err(err) = stage_copy(&original, &target) {
            drop(source);
            return fallback(err);
        }
        // Startup repair can be slow or fail. Keep the original active until
        // this copy has been fully opened and checked.
        let db = open_staged_copy(&target_path, guard)?;
        retire_original(&original, &recovery)?;
        publish_copy(&target)?;
        tracing::info!(
            "Moved default store to '{target_path}'. Recovery copy: '{}'",
            recovery.display()
        );
        drop(fallback);
        config.db_path = target_path;
        Ok(db)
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
    ///
    /// # Returns
    /// Success once a copy is published to the staging path.
    ///
    /// # Errors
    /// Returns an error if the copy cannot be validated, synced or staged.
    pub(super) fn stage_copy(original: &Path, target: &Path) -> Result<(), AppError> {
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
        if has_staged_copy(target)? {
            // Keep the previous copy until its replacement has been validated.
            let pin = original.with_file_name(MIGRATION_SOURCE);
            if !same_migration_file(&pin.symlink_metadata().map_err(storage)?, original) {
                return Err(storage("Cache database changed while staging"));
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
        let db = Database::open_locked_file(&staged, guard)?;
        fs::File::open(&staged)
            .and_then(|file| file.sync_all())
            .map_err(storage)?;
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
mod tests {
    use super::*;
    use crate::{
        config::{
            api_addr_file_path_from_env_or_default,
            default_store::{MIGRATION_COPY, MIGRATION_SOURCE, RECOVERY},
            is_default_db_path,
        },
        db::{paste::META_SCHEMA_VERSION_KEY, tables::PASTES_META_STATE},
        env::{env_lock, EnvGuard},
        models::paste::{Paste, UpdatePasteRequest},
        test_support::with_db_init_test_lock,
    };
    use redb::ReadableDatabase;
    use std::{fs, os::unix::fs::PermissionsExt, path::Path};

    fn with_cache_store(run: impl FnOnce(&Path, &Path, &str)) {
        let _env = env_lock().lock().unwrap();
        let home = tempfile::tempdir().unwrap();
        let _home = EnvGuard::set("HOME", home.path().to_str().unwrap());
        let _data = EnvGuard::set("XDG_DATA_HOME", home.path().join("data").to_str().unwrap());
        let _db = EnvGuard::remove("DB_PATH");
        let old = cache_store();
        let new = persistent_store();
        #[cfg(target_os = "linux")]
        assert_eq!(new, home.path().join("data/localpaste/db"));
        with_db_init_test_lock(|| {
            let paste = Paste::new("initial".into(), "kept".into());
            let db = Database::new(old.to_str().unwrap()).unwrap();
            db.pastes.create(&paste).unwrap();
            db.pastes
                .update(
                    &paste.id,
                    UpdatePasteRequest {
                        content: Some("saved".into()),
                        tags: Some(vec!["tag".into()]),
                        language: Some("rust".into()),
                        language_is_manual: Some(true),
                        name: None,
                        folder_id: None,
                    },
                    None,
                )
                .unwrap();
            drop(db);
            run(&old, &new, &paste.id);
        });
    }

    fn check_saved(db: &Database, id: &str) {
        let head = db.pastes.get(id).unwrap().unwrap();
        assert_eq!(head.content, "saved");
        assert_eq!(head.tags, ["tag"]);
        assert!(head.language_is_manual);
        let versions = db.pastes.list_versions(id, None).unwrap().unwrap();
        assert_eq!(versions.len(), 1);
        let snapshot = versions[0].version_id_ms;
        let version = db.pastes.get_version(id, snapshot).unwrap();
        assert_eq!(version.unwrap().content, "initial");
    }

    fn with_read_only_directory<T>(path: &Path, run: impl FnOnce() -> T) -> Option<T> {
        let original_permissions = fs::metadata(path).unwrap().permissions();
        let read_only = fs::Permissions::from_mode(original_permissions.mode() & !0o222);
        fs::set_permissions(path, read_only).unwrap();
        // A privileged test runner can still create files in this directory.
        let result = tempfile::tempfile_in(path).is_err().then(run);
        fs::set_permissions(path, original_permissions).unwrap();
        result
    }

    #[test]
    fn discovery_follows_verified_move_and_recovery_copy_reopens() {
        with_cache_store(|old, new, id| {
            let mut config = Config::from_env().unwrap();
            let mut stale_config = config.clone();
            assert_eq!(
                api_addr_file_path_from_env_or_default().unwrap(),
                old.join(".api-addr")
            );
            assert!(!new.exists());
            let db = config.open_database().unwrap();
            check_saved(&db, id);
            assert_eq!(Path::new(&config.db_path), new);
            assert!(is_default_db_path(&config.db_path));
            assert_eq!(
                api_addr_file_path_from_env_or_default().unwrap(),
                new.join(".api-addr")
            );
            assert!(!old.join("data.redb").exists());
            assert!(stale_config.backup_database().is_err());
            // Migration can also win after backup's file check, before its lock.
            let path = &stale_config.db_path;
            let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(path).unwrap());
            assert!(Database::open_locked(guard).is_err());
            assert!(!old.join("data.redb").exists());
            drop(db);

            check_saved(&stale_config.open_database().unwrap(), id);
            assert_eq!(config.db_path, stale_config.db_path);
            let restored = old.join("recovered");
            fs::create_dir(&restored).unwrap();
            fs::copy(old.join(RECOVERY), restored.join(REDB_FILE_NAME)).unwrap();
            check_saved(&Database::new(restored.to_str().unwrap()).unwrap(), id);
            fs::rename(new, new.with_file_name("away")).unwrap();
            assert!(Config::from_env().unwrap_err().contains(RECOVERY));
        });
    }

    #[test]
    fn explicit_path_bypasses_migration_and_conflicts_block_discovery() {
        with_cache_store(|old, new, id| {
            {
                let _override = EnvGuard::set("DB_PATH", old.to_str().unwrap());
                check_saved(&Config::from_env().unwrap().open_database().unwrap(), id);
                assert!(!new.exists());
            }
            drop(Database::new(new.to_str().unwrap()).unwrap());
            let err = Config::from_env().unwrap_err();
            assert!(
                err.contains("DB_PATH")
                    && err.contains(new.to_str().unwrap())
                    && err.contains(old.to_str().unwrap())
            );
            assert!(Config::from_env_strict().is_err());
            assert!(api_addr_file_path_from_env_or_default().is_err());
            let _override = EnvGuard::set("DB_PATH", old.to_str().unwrap());
            let db = Config::from_env_strict().unwrap().open_database().unwrap();
            check_saved(&db, id);
            assert!(!is_default_db_path(old.to_str().unwrap()));
        });
    }

    #[test]
    fn migration_rejects_a_writer_using_a_file_alias_until_it_closes() {
        with_cache_store(|old, new, id| {
            let alias = old.with_file_name("alias");
            fs::create_dir(&alias).unwrap();
            fs::hard_link(old.join(REDB_FILE_NAME), alias.join(REDB_FILE_NAME)).unwrap();
            let writer = {
                let _path = EnvGuard::set("DB_PATH", alias.to_str().unwrap());
                Config::from_env().unwrap().open_database().unwrap()
            };
            let mut config = Config::from_env().unwrap();
            assert!(config.open_database().is_err());
            assert!(old.join(REDB_FILE_NAME).is_file());
            assert!(!new.join(REDB_FILE_NAME).exists());
            check_saved(&writer, id);
            drop(writer);
            check_saved(&config.open_database().unwrap(), id);
            assert_eq!(Path::new(&config.db_path), new);
        });
    }

    #[test]
    fn locked_source_blocks_migration_and_unwritable_destination_preserves_source() {
        with_cache_store(|old, new, id| {
            let db = Database::new(old.to_str().unwrap()).unwrap();
            assert!(Config::from_env().unwrap().open_database().is_err());
            assert!(!new.exists());
            drop(db);
            fs::create_dir_all(new.parent().unwrap()).unwrap();
            let guard = lock::acquire_owner_lock_for_lifetime(new.to_str().unwrap()).unwrap();
            assert!(Config::from_env().unwrap().open_database().is_err());
            drop(guard);
            fs::rename(new, new.with_file_name("locked")).unwrap();
            fs::write(new, b"occupied").unwrap();
            let mut config = Config::from_env().unwrap();
            check_saved(&config.open_database().unwrap(), id);
            assert_eq!(Path::new(&config.db_path), old);
            assert_eq!(fs::read(new).unwrap(), b"occupied");
            assert!(!old.join(RECOVERY).exists());
        });
    }

    #[test]
    fn cache_move_never_replaces_a_missing_store_or_its_last_backup() {
        with_cache_store(|old, new, id| {
            let _limit = EnvGuard::set("LOCALPASTE_BACKUP_RETENTION_LIMIT", "1");
            let _backup = EnvGuard::set("AUTO_BACKUP", "true");
            let mut config = Config::from_env().unwrap();
            let previous = Database::new(new.to_str().unwrap()).unwrap();
            let paste = Paste::new("important".into(), "persistent".into());
            previous.pastes.create(&paste).unwrap();
            let manager = previous.backup_manager().unwrap();
            let backup = manager.create_backup(&previous.db).unwrap();
            drop(previous);
            fs::rename(new.join(REDB_FILE_NAME), new.join("unavailable")).unwrap();
            assert!(Config::from_env().is_err());
            assert!(config.open_runtime_database().is_err());
            assert!(!new.join(REDB_FILE_NAME).exists());
            assert!(Path::new(&backup).is_file());
            check_saved(&Database::new(old.to_str().unwrap()).unwrap(), id);
        });
    }

    #[test]
    fn read_only_empty_destination_preserves_source() {
        with_cache_store(|old, new, id| {
            fs::create_dir_all(new).unwrap();
            let mut config = Config::from_env().unwrap();
            let Some(opened) = with_read_only_directory(new, || config.open_database()) else {
                return;
            };
            check_saved(&opened.unwrap(), id);
            assert_eq!(Path::new(&config.db_path), old);
            assert!(!new.join("data.redb").exists());
            assert_eq!(Config::from_env().unwrap().db_path, config.db_path);
        });
    }

    #[test]
    fn failed_source_retirement_leaves_no_published_copy_and_allows_retry() {
        with_cache_store(|old, new, id| {
            let mut config = Config::from_env().unwrap();
            let Some(opened) = with_read_only_directory(old, || config.open_database()) else {
                return;
            };
            let failure = opened.err().expect("read-only source cannot be retired");
            let message = failure.to_string();
            assert!(message.contains("Could not retire"), "{message}");
            assert!(!new.join("data.redb").exists());
            assert!(old.join("data.redb").exists());
            assert!(!old.join(RECOVERY).exists());
            let mut retry = Config::from_env().unwrap();
            assert_eq!(Path::new(&retry.db_path), old);
            check_saved(&retry.open_database().unwrap(), id);
            assert_eq!(Path::new(&retry.db_path), new);
        });
    }

    #[test]
    fn interrupted_move_resumes_at_every_publication_boundary() {
        for (retired, published, removed_staging_name) in [
            (false, false, false),
            (true, false, false),
            (true, true, false),
            (true, true, true),
        ] {
            with_cache_store(|old, new, id| {
                let original = old.join(REDB_FILE_NAME);
                let staged = new.join(MIGRATION_COPY);
                let mut stale_config = Config::from_env().unwrap();
                fs::create_dir_all(new).unwrap();
                let old_guard =
                    lock::acquire_owner_lock_for_lifetime(old.to_str().unwrap()).unwrap();
                let new_guard =
                    Arc::new(lock::acquire_owner_lock_for_lifetime(new.to_str().unwrap()).unwrap());
                // Require the upgrade's real startup backup and projection rebuild.
                let raw = redb::Database::open(&original).unwrap();
                let write = raw.begin_write().unwrap();
                write
                    .open_table(PASTES_META_STATE)
                    .unwrap()
                    .remove(META_SCHEMA_VERSION_KEY)
                    .unwrap();
                write.commit().unwrap();
                drop(raw);
                fs::hard_link(&original, old.join(MIGRATION_SOURCE)).unwrap();
                move_store::stage_copy(&original, new).unwrap();
                if retired {
                    let ready =
                        move_store::open_staged_copy(new.to_str().unwrap(), Arc::clone(&new_guard))
                            .unwrap();
                    check_saved(&ready, id);
                    drop(ready);
                    move_store::retire_original(&original, &old.join(RECOVERY)).unwrap();
                }
                if published {
                    fs::hard_link(&staged, new.join(REDB_FILE_NAME)).unwrap();
                }
                if removed_staging_name {
                    fs::remove_file(&staged).unwrap();
                }
                let selected = if retired { new } else { old };
                assert_eq!(
                    api_addr_file_path_from_env_or_default().unwrap(),
                    selected.join(".api-addr")
                );
                let mut config = Config::from_env().unwrap();
                let busy = config.open_database().err().expect("move holds both locks");
                assert!(busy.to_string().contains("already held"), "{busy}");
                // Exiting without cleanup releases the locks and leaves these files behind.
                drop((new_guard, old_guard));

                if retired && !published {
                    let err = config.backup_database().unwrap_err();
                    assert!(err.to_string().contains("finish the pending"), "{err}");
                }
                check_saved(&stale_config.open_database().unwrap(), id);
                assert_eq!(Path::new(&stale_config.db_path), new);
                assert!(!original.exists());
                assert!(!staged.exists());
                assert!(old.join(RECOVERY).is_file());
                check_saved(&Config::from_env().unwrap().open_database().unwrap(), id);
                let prefix = "data.redb.backup.";
                let backups: Vec<_> = fs::read_dir(new)
                    .unwrap()
                    .map(|entry| entry.unwrap())
                    .filter(|entry| entry.file_name().to_string_lossy().starts_with(prefix))
                    .collect();
                assert_eq!(backups.len(), 1, "one schema backup in the destination");
                let backup = redb::Database::open(backups[0].path()).unwrap();
                let read = backup.begin_read().unwrap();
                assert!(
                    read.open_table(PASTES_META_STATE)
                        .unwrap()
                        .get(META_SCHEMA_VERSION_KEY)
                        .unwrap()
                        .is_none(),
                    "the backup must preserve the pre-repair schema"
                );
            });
        }
    }

    #[test]
    fn interrupted_move_keeps_the_source_link_recoverable_before_staging() {
        with_cache_store(|old, new, id| {
            let mut config = Config::from_env().unwrap();
            let original = old.join(REDB_FILE_NAME);
            let pin = old.join(MIGRATION_SOURCE);
            fs::hard_link(&original, &pin).unwrap();
            fs::remove_file(&original).unwrap();
            assert!(api_addr_file_path_from_env_or_default()
                .unwrap_err()
                .contains(MIGRATION_SOURCE));
            assert!(config.open_database().is_err());
            assert!(!new.join(REDB_FILE_NAME).exists());
            fs::hard_link(&pin, original).unwrap();
            check_saved(&config.open_database().unwrap(), id);
            assert!(!pin.exists());
        });
    }

    #[test]
    fn interrupted_move_never_replaces_the_only_surviving_copy() {
        with_cache_store(|old, new, id| {
            let mut cache_config = Config::from_env().unwrap();
            fs::create_dir_all(new).unwrap();
            let original = old.join(REDB_FILE_NAME);
            move_store::stage_copy(&original, new).unwrap();
            move_store::retire_original(&original, &old.join(RECOVERY)).unwrap();
            let mut prepared_config = Config::from_env().unwrap();
            let staged = new.join(MIGRATION_COPY);
            let bytes = fs::read(&staged).unwrap();
            fs::rename(old, old.with_file_name("cleared-cache")).unwrap();

            for recreated in [false, true] {
                if recreated {
                    // An older build starts on a clean cache after the interruption.
                    drop(Database::new(old.to_str().unwrap()).unwrap());
                }
                let error = api_addr_file_path_from_env_or_default().unwrap_err();
                assert!(
                    error.contains(MIGRATION_COPY) && error.contains("DB_PATH"),
                    "{error}"
                );
                assert!(Config::from_env_strict().is_err());
                assert!(prepared_config.open_database().is_err());
                assert!(cache_config.open_database().is_err());
                assert!(!new.join(REDB_FILE_NAME).exists());
                assert_eq!(fs::read(&staged).unwrap(), bytes);
            }
            let recovered = new.join("recovered");
            fs::create_dir(&recovered).unwrap();
            fs::copy(staged, recovered.join(REDB_FILE_NAME)).unwrap();
            check_saved(&Database::new(recovered.to_str().unwrap()).unwrap(), id);
        });
    }

    #[test]
    fn interrupted_move_retries_edits_only_from_the_same_source_file() {
        with_cache_store(|old, new, id| {
            let mut config = Config::from_env().unwrap();
            fs::create_dir_all(new).unwrap();
            let original = old.join(REDB_FILE_NAME);
            fs::hard_link(&original, old.join(MIGRATION_SOURCE)).unwrap();
            move_store::stage_copy(&original, new).unwrap();
            let path = new.to_str().unwrap();
            let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(path).unwrap());
            drop(move_store::open_staged_copy(path, guard).unwrap());
            let staged = new.join(MIGRATION_COPY);
            let bytes = fs::read(&staged).unwrap();
            let replaced = old.join("displaced-database");
            fs::rename(&original, &replaced).unwrap();
            let replacement = new.join("replacement-source");
            drop(Database::new(replacement.to_str().unwrap()).unwrap());
            fs::rename(replacement.join(REDB_FILE_NAME), &original).unwrap();
            assert!(config.open_database().is_err());
            assert!(Config::from_env().is_err());
            assert_eq!(fs::read(&staged).unwrap(), bytes);

            fs::rename(&original, old.join("replacement")).unwrap();
            fs::rename(replaced, &original).unwrap();
            let extra = Paste::new("after interruption".into(), "newer".into());
            let db = Database::new(old.to_str().unwrap()).unwrap();
            db.pastes.create(&extra).unwrap();
            drop(db);
            let migrated = config.open_database().unwrap();
            check_saved(&migrated, id);
            assert!(migrated.pastes.get(&extra.id).unwrap().is_some());
            assert_eq!(Path::new(&config.db_path), new);
            assert!(!staged.exists());
        });
    }

    #[test]
    fn staged_startup_failure_keeps_the_original_active() {
        use redb::TableHandle;

        with_cache_store(|old, new, _id| {
            let original = old.join(REDB_FILE_NAME);
            let raw = redb::Database::open(&original).unwrap();
            let write = raw.begin_write().unwrap();
            write.delete_table(PASTES_META_STATE).unwrap();
            write
                .open_table(redb::TableDefinition::<u64, u64>::new(
                    PASTES_META_STATE.name(),
                ))
                .unwrap();
            write.commit().unwrap();
            drop(raw);

            let mut config = Config::from_env().unwrap();
            let err = config
                .open_database()
                .err()
                .expect("staged schema cannot open");
            assert!(err.to_string().contains(PASTES_META_STATE.name()), "{err}");
            assert!(original.is_file());
            assert!(!old.join(RECOVERY).exists());
            assert!(!new.join(REDB_FILE_NAME).exists());
            assert_eq!(Path::new(&config.db_path), old);
            assert_eq!(Path::new(&Config::from_env().unwrap().db_path), old);
        });
    }

    #[test]
    fn unfinished_move_does_not_overwrite_an_independent_destination() {
        with_cache_store(|old, new, id| {
            let original = old.join(REDB_FILE_NAME);
            let recovery = old.join(RECOVERY);
            fs::create_dir_all(new).unwrap();
            move_store::stage_copy(&original, new).unwrap();
            let guard =
                Arc::new(lock::acquire_owner_lock_for_lifetime(new.to_str().unwrap()).unwrap());
            drop(move_store::open_staged_copy(new.to_str().unwrap(), guard).unwrap());
            move_store::retire_original(&original, &recovery).unwrap();
            let mut config = Config::from_env().unwrap();
            let independent = Paste::new("different body".into(), "destination".into());
            let other = new.join("independent-store");
            let db = Database::new(other.to_str().unwrap()).unwrap();
            db.pastes.create(&independent).unwrap();
            drop(db);
            fs::rename(other.join(REDB_FILE_NAME), new.join(REDB_FILE_NAME)).unwrap();

            let err = api_addr_file_path_from_env_or_default().unwrap_err();
            assert!(err.contains("unfinished migration"), "{err}");
            let err = config.open_database().err().expect("two distinct stores");
            assert!(err.to_string().contains("unfinished migration"), "{err}");
            assert!(new.join(MIGRATION_COPY).is_file());
            assert!(recovery.is_file());
            assert!(!original.exists());
            let db = Database::new(new.to_str().unwrap()).unwrap();
            let actual = db.pastes.get(&independent.id).unwrap().unwrap();
            assert_eq!(actual.content, independent.content);
            assert!(db.pastes.get(id).unwrap().is_none());
        });
    }

    #[test]
    fn alias_of_cache_store_is_already_the_persistent_store() {
        with_cache_store(|old, new, id| {
            fs::create_dir_all(new.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(old, new).unwrap();
            check_saved(&Config::from_env().unwrap().open_database().unwrap(), id);
            assert!(old.join("data.redb").is_file());
            assert!(!old.join(RECOVERY).exists());
        });
    }
}
