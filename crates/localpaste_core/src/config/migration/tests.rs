//! Exercise recovery at each durable boundary of the default-store move.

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
        fs::set_permissions(old.join(REDB_FILE_NAME), fs::Permissions::from_mode(0o644)).unwrap();
        let original_bytes = fs::read(old.join(REDB_FILE_NAME)).unwrap();
        let db = config.open_database().unwrap();
        check_saved(&db, id);
        assert_eq!(Path::new(&config.db_path), new);
        assert!(is_default_db_path(&config.db_path));
        assert_eq!(
            api_addr_file_path_from_env_or_default().unwrap(),
            new.join(".api-addr")
        );
        assert!(!old.join("data.redb").exists());
        assert_eq!(fs::read(old.join(RECOVERY)).unwrap(), original_bytes);
        for path in [old.join(RECOVERY), new.join(REDB_FILE_NAME)] {
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        assert!(stale_config.backup_database().is_err());
        // Migration can also win after backup's file check, before its lock.
        let path = &stale_config.db_path;
        let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(path).unwrap());
        assert!(Database::open_locked(guard).is_err());
        assert!(!old.join("data.redb").exists());
        drop(db);

        let external = tempfile::tempdir().unwrap();
        let _destination =
            EnvGuard::set("LOCALPASTE_BACKUP_DIR", external.path().to_str().unwrap());
        let active = stale_config.open_database().unwrap();
        check_saved(&active, id);
        let snapshot = active
            .backup_manager()
            .unwrap()
            .create_backup(&active.db)
            .unwrap();
        drop(active);
        assert_eq!(config.db_path, stale_config.db_path);
        let restored = old.join("recovered");
        fs::create_dir(&restored).unwrap();
        fs::copy(old.join(RECOVERY), restored.join(REDB_FILE_NAME)).unwrap();
        check_saved(&Database::new(restored.to_str().unwrap()).unwrap(), id);
        fs::rename(new, new.with_file_name("away")).unwrap();
        let error = Config::from_env().unwrap_err();
        assert!(error.contains(RECOVERY), "{error}");
        assert!(error.contains(&snapshot), "{error}");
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
fn post_migration_conflict_identifies_an_empty_recreated_cache() {
    with_cache_store(|old, new, id| {
        check_saved(&Config::from_env().unwrap().open_database().unwrap(), id);
        // Old builds can create a new database without checking the recovery file.
        let recreated = old.join("recreated");
        drop(Database::new(recreated.to_str().unwrap()).unwrap());
        fs::rename(recreated.join(REDB_FILE_NAME), old.join(REDB_FILE_NAME)).unwrap();
        let error = Config::from_env().unwrap_err();
        assert!(error.contains("former cache database is empty"), "{error}");
        let moved = new.with_file_name("away");
        fs::rename(new, &moved).unwrap();
        let error = Config::from_env().unwrap_err();
        assert!(
            error.contains("former cache database is empty") && error.contains(RECOVERY),
            "{error}"
        );
        fs::rename(&moved, new).unwrap();
        fs::rename(old.join(RECOVERY), old.join("archived")).unwrap();
        let error = Config::from_env().unwrap_err();
        assert!(error.contains("former cache database is empty"), "{error}");
        let cached = Database::new(old.to_str().unwrap()).unwrap();
        let newer = Paste::new("edited in the old build".into(), "do not lose".into());
        cached.pastes.create(&newer).unwrap();
        drop(cached);
        let error = Config::from_env().unwrap_err();
        assert!(!error.contains("former cache database is empty"), "{error}");
        assert!(error.contains(old.to_str().unwrap()) && error.contains(new.to_str().unwrap()));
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
    with_cache_store(|old, new, _| {
        let external = tempfile::tempdir().unwrap();
        let _destination =
            EnvGuard::set("LOCALPASTE_BACKUP_DIR", external.path().to_str().unwrap());
        let db = Database::new(old.to_str().unwrap()).unwrap();
        let backup = db.backup_manager().unwrap().create_backup(&db.db).unwrap();
        drop(db);
        fs::rename(old, old.with_file_name("unavailable")).unwrap();
        let err = api_addr_file_path_from_env_or_default().unwrap_err();
        assert!(err.contains(&backup), "{err}");
        assert!(Config::from_env().is_err());
        assert!(!new.exists());
        assert!(!old.exists());
        assert!(Path::new(&backup).is_file());
    });
    with_cache_store(|old, new, _| {
        let volume = old.with_file_name("volume");
        fs::rename(old, &volume).unwrap();
        std::os::unix::fs::symlink(&volume, old).unwrap();
        assert_eq!(Path::new(&Config::from_env().unwrap().db_path), old);
        fs::rename(volume, old.with_file_name("unavailable")).unwrap();
        assert!(api_addr_file_path_from_env_or_default().is_err());
        assert!(Config::from_env().is_err());
        assert!(!new.exists());
    });
    with_cache_store(|old, new, _| {
        let backup = old.join("data.redb.backup.123.redb");
        fs::rename(old.join(REDB_FILE_NAME), &backup).unwrap();
        fs::remove_file(old.join(crate::DB_OWNER_LOCK_FILE_NAME)).unwrap();
        let err = api_addr_file_path_from_env_or_default().unwrap_err();
        assert!(err.contains("data.redb.backup.123.redb"), "{err}");
        assert!(Config::from_env().is_err());
        assert!(!new.exists());
        assert!(backup.is_file());
    });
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
            let old_guard = lock::acquire_owner_lock_for_lifetime(old.to_str().unwrap()).unwrap();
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
            move_store::stage_copy(&original, new, None).unwrap();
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
            assert!(
                !new.join(crate::db::backup::STARTUP_BACKUP_DIR).exists(),
                "the original cache database is the pre-repair backup"
            );
            let backup = redb::ReadOnlyDatabase::open(old.join(RECOVERY)).unwrap();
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
        move_store::stage_copy(&original, new, None).unwrap();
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
fn interrupted_move_recovers_newer_commits_from_an_unclean_source() {
    with_cache_store(|old, new, id| {
        let original = old.join(REDB_FILE_NAME);
        fs::create_dir_all(new).unwrap();
        fs::hard_link(&original, old.join(MIGRATION_SOURCE)).unwrap();
        move_store::stage_copy(&original, new, None).unwrap();
        let extra = Paste::new("after interruption".into(), "newer".into());
        let db = Database::new(old.to_str().unwrap()).unwrap();
        db.pastes.create(&extra).unwrap();
        // Capture the committed bytes before redb records a clean shutdown.
        let dirty = fs::read(&original).unwrap();
        drop(db);
        fs::write(&original, &dirty).unwrap();
        assert!(matches!(
            redb::ReadOnlyDatabase::open(&original),
            Err(redb::DatabaseError::RepairAborted)
        ));
        let mut config = Config::from_env().unwrap();
        let migrated = config.open_database().unwrap();
        check_saved(&migrated, id);
        assert!(migrated.pastes.get(&extra.id).unwrap().is_some());
        assert_eq!(Path::new(&config.db_path), new);
        assert_eq!(fs::read(old.join(RECOVERY)).unwrap(), dirty);
    });
}

#[test]
fn interrupted_move_retries_edits_only_from_the_same_source_file() {
    with_cache_store(|old, new, id| {
        let mut config = Config::from_env().unwrap();
        fs::create_dir_all(new).unwrap();
        let original = old.join(REDB_FILE_NAME);
        fs::hard_link(&original, old.join(MIGRATION_SOURCE)).unwrap();
        move_store::stage_copy(&original, new, None).unwrap();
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
        let intact_source = fs::read(&original).unwrap();
        fs::write(&original, []).unwrap();
        assert!(config.open_database().is_err());
        assert_eq!(fs::read(&staged).unwrap(), bytes);
        fs::write(&original, intact_source).unwrap();
        let extra = Paste::new("after interruption".into(), "newer".into());
        let db = Database::new(old.to_str().unwrap()).unwrap();
        db.pastes.create(&extra).unwrap();
        drop(db);
        let scratch = tempfile::Builder::new()
            .prefix(".localpaste-migration-")
            .tempdir_in(new)
            .unwrap()
            .keep();
        fs::write(scratch.join(REDB_FILE_NAME), [0; 64]).unwrap();
        let migrated = config.open_database().unwrap();
        check_saved(&migrated, id);
        assert!(migrated.pastes.get(&extra.id).unwrap().is_some());
        assert_eq!(Path::new(&config.db_path), new);
        assert!(!staged.exists());
        assert!(!scratch.exists());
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
        move_store::stage_copy(&original, new, None).unwrap();
        let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(new.to_str().unwrap()).unwrap());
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
