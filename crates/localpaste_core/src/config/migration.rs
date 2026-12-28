//! Move an unambiguous cache store on writer startup. Discovery never writes.

use super::Config;
use crate::db::{
    backup::BackupManager, lock, looks_like_legacy_sled_layout, tables::REDB_FILE_NAME,
};
use crate::{AppError, Database};
use std::{path::Path, sync::Arc};

impl Config {
    #[cfg(not(windows))]
    fn uses_cache_default(&self) -> bool {
        std::env::var("DB_PATH").map_or(true, |path| path.trim().is_empty())
            && Path::new(&self.db_path) == super::default_store::cache_store()
            && Path::new(&self.db_path) != super::default_store::persistent_store()
    }

    /// Open the configured store and update its path after a successful default-store move.
    ///
    /// # Returns
    /// The active database with its writer lock held.
    ///
    /// # Errors
    /// Returns an error if ownership, store selection or startup fails.
    pub fn open_database(&mut self) -> Result<Database, AppError> {
        #[cfg(not(windows))]
        if self.uses_cache_default() {
            return move_store::open_cache_store(self);
        }
        Database::new(&self.db_path)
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
            return Ok(None);
        }
        let manager = BackupManager::from_env(&self.db_path)?;
        let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(&self.db_path)?);
        // Migration may have retired the file between discovery and locking.
        let db = Database::open_locked(&self.db_path, guard)?;
        manager.create_backup(&db.db).map(Some)
    }
}

#[cfg(not(windows))]
mod move_store {
    use super::super::default_store::{
        default_db_path, has_store, path_string, persistent_store, RECOVERY,
    };
    use super::*;
    use crate::db::tables::PASTES;
    use redb::ReadableDatabase;
    use std::{fs, io::ErrorKind};
    use tempfile::TempPath;

    fn storage(err: impl std::fmt::Display) -> AppError {
        AppError::StorageMessage(format!("Default database migration failed: {err}"))
    }

    /// Keep both owner locks through publication, startup and retirement of the original.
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
            return Database::new(&config.db_path);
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
            if has_store(&target).map_err(storage)? {
                return Err(storage(format!("{err}. Set DB_PATH to choose a store.")));
            }
            tracing::warn!("{err}. Continuing with '{}'", original.display());
            Database::open_locked(&config.db_path, old_guard)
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
        if has_store(&target).map_err(storage)? {
            return Err(storage(
                "Destination already contains a database. Set DB_PATH to choose a store.",
            ));
        }
        if let Err(err) = stage_copy(&original, &target) {
            return fallback(err);
        }
        let finish = || -> Result<Database, AppError> {
            let db = Database::open_locked(&target_path, Arc::clone(&guard))?;
            fs::File::open(&target)
                .and_then(|file| file.sync_all())
                .map_err(storage)?;
            fs::rename(&original, &recovery).map_err(|err| {
                storage(format!("Could not retire '{}': {err}", original.display()))
            })?;
            Ok(db)
        };
        let db = match finish() {
            Ok(db) => db,
            Err(err) => {
                // Both owner locks remain held, and stage_copy published this
                // file without replacing any existing database.
                let published = target.join(REDB_FILE_NAME);
                fs::remove_file(&published).map_err(|cleanup_err| {
                    AppError::StorageMessage(format!(
                        "{err}. Could not remove migration copy '{}': {cleanup_err}. Set DB_PATH to choose a store.",
                        published.display()
                    ))
                })?;
                return Err(err);
            }
        };
        tracing::info!(
            "Moved default store to '{target_path}'. Recovery copy: '{}'",
            recovery.display()
        );
        config.db_path = target_path;
        Ok(db)
    }

    fn stage_copy(original: &Path, target: &Path) -> Result<(), AppError> {
        let staging = tempfile::Builder::new()
            .prefix(".localpaste-migration-")
            .tempdir_in(target)
            .map_err(storage)?;
        let staged = TempPath::from_path(staging.path().join(REDB_FILE_NAME));
        fs::copy(original, &staged).map_err(storage)?;
        {
            let db = redb::Database::open(&staged)?;
            db.begin_read()?.open_table(PASTES)?;
        }
        fs::File::open(&staged)
            .and_then(|file| file.sync_all())
            .map_err(storage)?;
        staged
            .persist_noclobber(target.join(REDB_FILE_NAME))
            .map_err(storage)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{
        config::{
            api_addr_file_path_from_env_or_default,
            default_store::{cache_store, persistent_store},
            is_default_db_path,
        },
        env::{env_lock, EnvGuard},
        models::paste::{Paste, UpdatePasteRequest},
        test_support::with_db_init_test_lock,
    };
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
        assert_eq!(
            db.pastes
                .get_version(id, versions[0].version_id_ms)
                .unwrap()
                .unwrap()
                .content,
            "initial"
        );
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
            assert!(Database::open_locked(path, guard).is_err());
            assert!(!old.join("data.redb").exists());
            drop(db);

            check_saved(&stale_config.open_database().unwrap(), id);
            assert_eq!(config.db_path, stale_config.db_path);
            let restored = old.join("recovered");
            fs::create_dir(&restored).unwrap();
            fs::copy(
                old.join("data.redb.before-migration"),
                restored.join("data.redb"),
            )
            .unwrap();
            check_saved(&Database::new(restored.to_str().unwrap()).unwrap(), id);
            fs::rename(new, new.with_file_name("away")).unwrap();
            assert!(Config::from_env()
                .unwrap_err()
                .contains("data.redb.before-migration"));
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
            check_saved(
                &Config::from_env_strict().unwrap().open_database().unwrap(),
                id,
            );
            assert!(!is_default_db_path(old.to_str().unwrap()));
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
            let guard =
                crate::db::lock::acquire_owner_lock_for_lifetime(new.to_str().unwrap()).unwrap();
            assert!(Config::from_env().unwrap().open_database().is_err());
            drop(guard);
            fs::rename(new, new.with_file_name("locked")).unwrap();
            fs::write(new, b"occupied").unwrap();
            let mut config = Config::from_env().unwrap();
            check_saved(&config.open_database().unwrap(), id);
            assert_eq!(Path::new(&config.db_path), old);
            assert_eq!(fs::read(new).unwrap(), b"occupied");
            assert!(!old.join("data.redb.before-migration").exists());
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
    fn failed_source_retirement_removes_published_copy_and_allows_retry() {
        with_cache_store(|old, new, id| {
            let mut config = Config::from_env().unwrap();
            let Some(opened) = with_read_only_directory(old, || config.open_database()) else {
                return;
            };
            let failure = opened.err().expect("read-only source cannot be retired");
            assert!(
                failure.to_string().contains("Could not retire"),
                "{failure}"
            );
            assert!(!new.join("data.redb").exists());
            assert!(old.join("data.redb").exists());
            assert!(!old.join("data.redb.before-migration").exists());
            let mut retry = Config::from_env().unwrap();
            assert_eq!(Path::new(&retry.db_path), old);
            check_saved(&retry.open_database().unwrap(), id);
            assert_eq!(Path::new(&retry.db_path), new);
        });
    }

    #[test]
    fn alias_of_cache_store_is_already_the_persistent_store() {
        with_cache_store(|old, new, id| {
            fs::create_dir_all(new.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(old, new).unwrap();
            check_saved(&Config::from_env().unwrap().open_database().unwrap(), id);
            assert!(old.join("data.redb").is_file());
            assert!(!old.join("data.redb.before-migration").exists());
        });
    }
}
