//! Startup behavior and invariant repair tests.

use super::*;
use crate::db::paste::META_SCHEMA_VERSION_KEY;
use crate::db::tables::{
    DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, PASTES,
    PASTES_BY_UPDATED, PASTES_META_STATE, REDB_FILE_NAME,
};
use crate::env::{env_lock, EnvGuard};
use crate::test_support::setup_temp_db_path;
use redb::ReadableDatabase;
use std::path::Path;
use tempfile::TempDir;

#[test]
fn database_new_reports_error_for_non_directory_db_path() {
    let temp_dir = TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("not-a-db-file");
    std::fs::write(&db_path, b"not-a-db").expect("seed file");

    let result = open_test_database_result(db_path.to_str().expect("path"));
    assert!(
        matches!(result, Err(AppError::StorageMessage(_))),
        "opening a non-directory DB_PATH should fail"
    );
}

#[test]
fn missing_store_cannot_replace_its_managed_backup_after_directory_loss() {
    let _env = env_lock().lock().unwrap();
    with_db_init_test_lock(|| {
        let (root, path) = setup_temp_db_path("store");
        let backups = root.path().join("backups");
        let _path = EnvGuard::set("DB_PATH", &path);
        let _destination = EnvGuard::set("LOCALPASTE_BACKUP_DIR", backups.to_str().unwrap());
        let _limit = EnvGuard::set("LOCALPASTE_BACKUP_RETENTION_LIMIT", "1");
        let _automatic = EnvGuard::set("AUTO_BACKUP", "true");
        let mut config = crate::Config::from_env().unwrap();
        let db = config.open_runtime_database().unwrap();
        let id = seed_versioned_paste(&db, "backed up", None);
        let backup = db.backup_manager().unwrap().create_backup(&db.db).unwrap();
        drop(db);
        fs::rename(&path, root.path().join("unavailable")).unwrap();

        for _ in 0..2 {
            let error = config.open_runtime_database().err().unwrap();
            assert!(error.to_string().contains("missing"), "{error}");
            assert!(!Path::new(&path).join(REDB_FILE_NAME).exists());
        }
        fs::copy(backup, Path::new(&path).join(REDB_FILE_NAME)).unwrap();
        let recovered = Database::new(&path).unwrap();
        assert_eq!(
            recovered.pastes.get(&id).unwrap().unwrap().content,
            "current content"
        );
    });
}

#[test]
fn current_marker_cannot_mask_a_missing_projection_table() {
    for missing_meta in [true, false] {
        let (root, path) = setup_temp_db_path("store");
        let db = open_test_database(&path);
        let id = seed_versioned_paste(&db, "indexed", None);
        let before = db.pastes.list_meta(10, None).unwrap();
        let txn = db.db.begin_write().unwrap();
        if missing_meta {
            assert!(txn.delete_table(PASTES_META).unwrap());
        } else {
            assert!(txn.delete_table(PASTES_BY_UPDATED).unwrap());
        }
        txn.commit().unwrap();
        drop(db);

        for _ in 0..2 {
            let reopened = open_test_database(&path);
            assert_eq!(reopened.pastes.list_meta(10, None).unwrap(), before);
            assert!(reopened.pastes.get(&id).unwrap().is_some());
            assert_eq!(startup_backup_files(&root.path().join("store")).len(), 1);
        }
    }
}

#[test]
fn missing_authoritative_table_does_not_create_an_empty_store() {
    let (_root, path) = setup_temp_db_path("store");
    let db = open_test_database(&path);
    let id = seed_versioned_paste(&db, "missing canonical row", None);
    let txn = db.db.begin_write().unwrap();
    assert!(txn.delete_table(PASTES).unwrap());
    txn.commit().unwrap();
    drop(db);
    let error = open_test_database_result(&path).err().unwrap();
    assert!(error.to_string().contains("pastes"), "{error}");
    let db = redb::Database::open(Path::new(&path).join(REDB_FILE_NAME)).unwrap();
    let read = db.begin_read().unwrap();
    assert!(matches!(
        read.open_table(PASTES),
        Err(redb::TableError::TableDoesNotExist(_))
    ));
    assert!(read
        .open_table(PASTES_META)
        .unwrap()
        .get(id.as_str())
        .unwrap()
        .is_some());
}

#[test]
fn existing_database_is_never_reinitialized_when_empty_truncated_or_missing() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().to_str().unwrap();
    let db = open_test_database_result(path).unwrap();
    let saved = Paste::new("keep me".into(), "existing paste".into());
    db.pastes.create(&saved).unwrap();
    let backup = db.backup_manager().unwrap().create_backup(&db.db).unwrap();
    drop(db);
    let data = dir.path().join(REDB_FILE_NAME);
    let bytes = std::fs::read(&data).unwrap();
    for chunk in [&bytes[..4096], &[][..]] {
        std::fs::write(&data, chunk).unwrap();
        let error = open_test_database_result(path).err().unwrap();
        assert!(error.to_string().contains(REDB_FILE_NAME), "{error}");
        assert_eq!(std::fs::read(&data).unwrap(), chunk);
    }
    std::fs::remove_file(&data).unwrap();
    let error = open_test_database_result(path).err().unwrap();
    assert!(error.to_string().contains("missing"), "{error}");
    assert!(!data.exists());
    std::fs::copy(&backup, &data).unwrap();
    let restored = open_test_database_result(path).unwrap();
    assert_eq!(
        restored.pastes.get(&saved.id).unwrap().unwrap().content,
        saved.content
    );
    drop(restored);
    std::fs::remove_file(&backup).unwrap();
    std::fs::remove_file(&data).unwrap();
    let error = open_test_database_result(path).err().unwrap();
    assert!(error.to_string().contains("initialized store"), "{error}");
    assert!(!data.exists());
}

#[test]
fn database_new_creates_backup_before_existing_schema_repair() {
    let temp_dir = TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("db");
    std::fs::create_dir_all(&db_path).expect("create db dir");
    let db_file = db_path.join(REDB_FILE_NAME);

    let raw_db = redb::Database::create(&db_file).expect("create raw old db");
    let paste = Paste::new("important text".to_string(), "saved paste".to_string());
    let encoded = bincode::serialize(&paste).expect("serialize paste");
    let write_txn = raw_db.begin_write().expect("begin write");
    {
        let mut pastes = write_txn.open_table(PASTES).expect("open pastes");
        pastes
            .insert(paste.id.as_str(), encoded.as_slice())
            .expect("insert paste");
        pastes
            .insert("unreadable", &b"invalid paste row"[..])
            .expect("insert unreadable row beside a readable paste");
    }
    write_txn.commit().expect("commit raw old db");
    drop(raw_db);

    assert!(
        startup_backup_files(&db_path).is_empty(),
        "test setup should start without backup files"
    );

    let db = open_test_database(db_path.to_str().expect("db path"));
    assert!(
        db.pastes
            .get(paste.id.as_str())
            .expect("load paste")
            .is_some(),
        "startup repair must preserve canonical paste rows"
    );
    assert!(matches!(
        db.pastes.get("unreadable"),
        Err(AppError::Serialization(_))
    ));
    assert_eq!(
        db.pastes.list_meta(10, None).unwrap()[0].id,
        paste.id,
        "healthy rows must still receive their metadata projection"
    );
    drop(db);

    let backup_files = startup_backup_files(&db_path);
    assert_eq!(
        backup_files.len(),
        1,
        "existing databases that need schema repair must be snapshotted first"
    );

    let backup_db = redb::Database::create(&backup_files[0]).expect("open backup");
    let read_txn = backup_db.begin_read().expect("begin backup read");
    let pastes = read_txn.open_table(PASTES).expect("open backup pastes");
    assert!(
        pastes
            .get(paste.id.as_str())
            .expect("backup paste lookup")
            .is_some(),
        "startup backup must contain pre-repair paste rows"
    );
    assert_eq!(
        pastes.get("unreadable").unwrap().unwrap().value(),
        b"invalid paste row",
    );
}

#[test]
fn full_disk_backup_failure_permits_only_a_projection_upgrade() {
    let capacity_error: startup_schema::Backup =
        |_, _| Err(redb::StorageError::Io(ErrorKind::StorageFull.into()).into());
    let permission_error: startup_schema::Backup =
        |_, _| Err(redb::StorageError::Io(ErrorKind::PermissionDenied.into()).into());
    for (table_missing, backup, expect_open) in [
        (false, capacity_error, true),
        (true, capacity_error, false),
        (false, permission_error, false),
    ] {
        let (_dir, path) = setup_temp_db_path("store");
        let db = open_test_database(&path);
        let paste = Paste::new("original".into(), "kept".into());
        db.pastes.create(&paste).unwrap();
        let saved = update_existing_paste(
            &db,
            &paste.id,
            update_request(Some("saved after the edit"), None, None, None),
            "edit before upgrade",
        );
        let mut stale = PasteMeta::from(&saved);
        stale.name = "stale projection".into();
        install_stale_meta_projection(&db, [stale], 31);
        if table_missing {
            let write = db.db.begin_write().unwrap();
            assert!(write
                .delete_table(crate::db::tables::FOLDERS_DELETING)
                .unwrap());
            write.commit().unwrap();
        }
        drop(db);

        let file = Path::new(&path).join(REDB_FILE_NAME);
        let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(&path).unwrap());
        let opened = with_db_init_test_lock(|| {
            Database::finish_open(&file, guard, open_existing_redb(&file), Some(backup))
        });
        if expect_open {
            let upgraded = opened.unwrap();
            assert_eq!(upgraded.pastes.list_meta(10, None).unwrap()[0].name, "kept");
            assert!(upgraded
                .pastes
                .get(&paste.id)
                .unwrap()
                .is_some_and(|paste| paste.content == saved.content));
            let version = upgraded
                .pastes
                .list_versions(&paste.id, None)
                .unwrap()
                .unwrap()[0]
                .version_id_ms;
            assert_eq!(
                upgraded
                    .pastes
                    .get_version(&paste.id, version)
                    .unwrap()
                    .unwrap()
                    .content,
                "original"
            );
        } else {
            let error = opened.err().expect("backup failure must stop startup");
            assert!(error
                .to_string()
                .contains("Failed to create startup backup"));
            let redb = redb::ReadOnlyDatabase::open(&file).unwrap();
            assert!(
                !startup_schema::meta_index_schema_current(&redb.begin_read().unwrap()).unwrap()
            );
        }
        assert!(startup_backup_files(Path::new(&path)).is_empty());
    }
}

#[test]
fn database_new_does_not_backup_current_schema_on_normal_reopen() {
    let (_temp_dir, db_path_str) = setup_temp_db_path("db");
    let db_path = Path::new(&db_path_str).to_path_buf();
    std::fs::create_dir_all(&db_path).unwrap();
    // First startup can stop while initializing a file in its private staging directory.
    let unfinished = db_path.join(".localpaste-initialization-crash1");
    std::fs::create_dir(&unfinished).unwrap();
    std::fs::write(unfinished.join(REDB_FILE_NAME), [0; 64]).unwrap();

    let db = open_test_database(&db_path_str);
    let paste = Paste::new("saved after retry".into(), "first paste".into());
    db.pastes.create(&paste).unwrap();
    drop(db);
    assert!(
        startup_backup_files(&db_path).is_empty(),
        "new database creation should not create a compatibility backup"
    );

    let reopened = open_test_database(&db_path_str);
    assert_eq!(
        reopened.pastes.get(&paste.id).unwrap().unwrap().content,
        paste.content,
    );
    let read_txn = reopened.db.begin_read().expect("begin read");
    let meta_state = read_txn
        .open_table(PASTES_META_STATE)
        .expect("open meta state");
    assert!(
        meta_state
            .get(META_SCHEMA_VERSION_KEY)
            .expect("schema lookup")
            .is_some(),
        "schema marker should be current after initial startup"
    );
    drop(read_txn);
    drop(reopened);

    assert!(
        startup_backup_files(&db_path).is_empty(),
        "current-schema reopen should not create a compatibility backup"
    );
}

#[test]
fn first_launch_resumes_from_a_complete_copy_and_an_empty_reservation() {
    let (root, source) = setup_temp_db_path("complete");
    drop(open_test_database(&source));
    for reserved in [false, true] {
        let destination = root
            .path()
            .join(if reserved { "reserved" } else { "prepared" });
        std::fs::create_dir(&destination).unwrap();
        let ready = destination.join(crate::db::initialize::PREPARED_FILE);
        std::fs::copy(Path::new(&source).join(REDB_FILE_NAME), &ready).unwrap();
        if reserved {
            std::fs::File::create(destination.join(REDB_FILE_NAME)).unwrap();
        }
        let db = open_test_database(destination.to_str().unwrap());
        assert!(!ready.exists());
        let paste = Paste::new("finished startup".into(), "kept".into());
        db.pastes.create(&paste).unwrap();
        drop(db);
        let reopened = open_test_database(destination.to_str().unwrap());
        assert_eq!(
            reopened.pastes.get(&paste.id).unwrap().unwrap().content,
            paste.content
        );
        drop(reopened);
        std::fs::copy(Path::new(&source).join(REDB_FILE_NAME), &ready).unwrap();
        std::fs::write(destination.join(REDB_FILE_NAME), []).unwrap();
        let error = open_test_database_result(destination.to_str().unwrap())
            .err()
            .unwrap();
        assert!(error.to_string().contains("initialized store"), "{error}");
        assert!(ready.exists());
        assert_eq!(
            destination.join(REDB_FILE_NAME).metadata().unwrap().len(),
            0
        );
    }
}

#[test]
fn repeated_schema_repair_keeps_bounded_recovery_backups() {
    let (_temp_dir, path) = setup_temp_db_path("db");
    let data = Path::new(&path).join(REDB_FILE_NAME);
    let manual = Path::new(&path).join("data.redb.backup.1.redb");
    let db = open_test_database(&path);
    let paste = Paste::new("initial".into(), "kept".into());
    db.pastes.create(&paste).unwrap();
    drop(db);
    std::fs::copy(&data, &manual).unwrap();
    let mut current = open_test_database(&path);
    for contents in ["first edit", "second edit", "third edit"] {
        current
            .pastes
            .update(
                &paste.id,
                update_request(Some(contents), None, None, None),
                None,
            )
            .unwrap();
        let write = current.db.begin_write().unwrap();
        write
            .open_table(PASTES_META_STATE)
            .unwrap()
            .remove(META_SCHEMA_VERSION_KEY)
            .unwrap();
        write.commit().unwrap();
        drop(current);
        current = open_test_database(&path);
        assert_eq!(
            current.pastes.get(&paste.id).unwrap().unwrap().content,
            contents
        );
    }
    assert!(manual.is_file());
    let mut kept = startup_backup_files(Path::new(&path))
        .iter()
        .map(|path| {
            let db = redb::ReadOnlyDatabase::open(path).unwrap();
            let read = db.begin_read().unwrap();
            let table = read.open_table(PASTES).unwrap();
            bincode::deserialize::<Paste>(table.get(paste.id.as_str()).unwrap().unwrap().value())
                .unwrap()
                .content
        })
        .collect::<Vec<_>>();
    kept.sort();
    assert_eq!(kept, ["second edit", "third edit"]);
    drop(current);
    std::fs::remove_file(data).unwrap();
    std::fs::remove_file(manual).unwrap();
    std::fs::remove_file(crate::db::lock::owner_lock_path(&path)).unwrap();
    let error = open_test_database_result(&path).err().unwrap();
    assert!(error
        .to_string()
        .contains(crate::db::backup::STARTUP_BACKUP_DIR));
}

#[test]
fn database_new_discards_persisted_deleted_paste_undo_on_restart() {
    let (_temp_dir, db_path_str) = setup_temp_db_path("db");
    let db = open_test_database(&db_path_str);
    let expired_paste_id = seed_versioned_paste(&db, "expired staged undo", None);
    assert!(TransactionOps::delete_paste_with_folder_staged_undo(
        &db,
        &expired_paste_id,
        "expired-token",
        10
    )
    .expect("stage expired undo"));

    let live_paste_id = seed_versioned_paste(&db, "live staged undo", None);
    assert!(TransactionOps::delete_paste_with_folder_staged_undo(
        &db,
        &live_paste_id,
        "live-token",
        i64::MAX
    )
    .expect("stage live undo"));
    drop(db);

    let reopened = open_test_database(&db_path_str);
    assert_staged_undo_token(&reopened, "expired-token", false);
    assert_staged_undo_token(&reopened, "live-token", false);
    assert!(reopened
        .pastes
        .get(&expired_paste_id)
        .expect("expired paste lookup")
        .is_none());
    assert!(reopened
        .pastes
        .get(&live_paste_id)
        .expect("live paste lookup")
        .is_none());
}

#[test]
fn database_new_prunes_unreadable_deleted_paste_undo_on_restart() {
    let (_temp_dir, db_path_str) = setup_temp_db_path("db");
    let db = open_test_database(&db_path_str);
    let token = "corrupt-startup-undo";

    let write_txn = db.db.begin_write().expect("begin write");
    {
        let mut deleted_pastes = write_txn
            .open_table(DELETED_PASTES)
            .expect("open deleted pastes");
        let mut deleted_versions_meta = write_txn
            .open_table(DELETED_PASTE_VERSIONS_META)
            .expect("open deleted version meta");
        let mut deleted_versions_content = write_txn
            .open_table(DELETED_PASTE_VERSIONS_CONTENT)
            .expect("open deleted version content");
        deleted_pastes
            .insert(token, &[][..])
            .expect("insert unreadable tombstone");
        deleted_versions_meta
            .insert(token, b"not-version-metadata".as_slice())
            .expect("insert unreadable version metadata");
        deleted_versions_content
            .insert((token, 1), b"staged-content".as_slice())
            .expect("insert staged version content");
    }
    write_txn.commit().expect("commit unreadable tombstone");
    assert_staged_undo_token(&db, token, true);
    drop(db);

    let reopened = open_test_database(&db_path_str);
    assert_staged_undo_token(&reopened, token, false);
}

#[test]
fn database_new_repairs_folder_count_drift_on_restart() {
    let (_temp_dir, db_path_str) = setup_temp_db_path("test.db");

    let db = open_test_database(&db_path_str);
    let folder = Folder::new("count-drift-folder".to_string());
    let folder_id = folder.id.clone();
    db.folders.create(&folder).expect("create folder");

    let mut paste_a = Paste::new("one".to_string(), "one".to_string());
    paste_a.folder_id = Some(folder_id.clone());
    let mut paste_b = Paste::new("two".to_string(), "two".to_string());
    paste_b.folder_id = Some(folder_id.clone());
    TransactionOps::create_paste_with_folder(&db, &paste_a, &folder_id).expect("create");
    TransactionOps::create_paste_with_folder(&db, &paste_b, &folder_id).expect("create");

    db.folders.set_count(&folder_id, 99).expect("drift");
    drop(db);

    let reopened = open_test_database(&db_path_str);
    let folder_after = reopened
        .folders
        .get(&folder_id)
        .expect("get folder")
        .expect("exists");
    let canonical_count = reopened
        .pastes
        .list_canonical_ids_batch(100, Some(&folder_id))
        .expect("list")
        .len();
    assert_eq!(folder_after.paste_count, canonical_count);
}

#[test]
fn database_new_repairs_orphan_folder_refs_on_restart() {
    let (_temp_dir, db_path_str) = setup_temp_db_path("test.db");

    let db = open_test_database(&db_path_str);
    let folder = Folder::new("orphan-folder".to_string());
    let folder_id = folder.id.clone();
    db.folders.create(&folder).expect("create folder");

    let mut paste = Paste::new("orphan body".to_string(), "orphan".to_string());
    paste.folder_id = Some(folder_id.clone());
    let paste_id = paste.id.clone();
    TransactionOps::create_paste_with_folder(&db, &paste, &folder_id).expect("create");

    db.folders.delete(&folder_id).expect("delete folder");
    drop(db);

    let reopened = open_test_database(&db_path_str);
    let repaired = reopened
        .pastes
        .get(&paste_id)
        .expect("get paste")
        .expect("paste exists");
    assert!(repaired.folder_id.is_none());
}

#[test]
fn database_new_repairs_orphan_folder_parent_refs_on_restart() {
    let (_temp_dir, db_path_str) = setup_temp_db_path("test.db");

    let db = open_test_database(&db_path_str);
    let root = Folder::new("root".to_string());
    let root_id = root.id.clone();
    db.folders.create(&root).expect("create root");

    let child = Folder::with_parent("child".to_string(), Some(root_id.clone()));
    let child_id = child.id.clone();
    db.folders.create(&child).expect("create child");

    db.folders.delete(&root_id).expect("delete root");
    drop(db);

    let reopened = open_test_database(&db_path_str);
    let repaired_child = reopened
        .folders
        .get(&child_id)
        .expect("get child")
        .expect("child exists");
    assert!(repaired_child.parent_id.is_none());
}

#[test]
fn database_new_clears_stale_folder_delete_markers() {
    let (_temp_dir, db_path_str) = setup_temp_db_path("test.db");

    let db = open_test_database(&db_path_str);
    let folder = Folder::new("marker-folder".to_string());
    let folder_id = folder.id.clone();
    db.folders.create(&folder).expect("create folder");
    db.folders.mark_deleting(&folder_id).expect("mark");
    assert!(db.folders.is_delete_marked(&folder_id).expect("marked"));
    drop(db);

    let reopened = open_test_database(&db_path_str);
    assert!(!reopened
        .folders
        .is_delete_marked(&folder_id)
        .expect("marked"));
}

#[test]
fn database_new_rejects_legacy_sled_layout_when_data_redb_missing() {
    let temp_dir = TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("legacy-db");
    std::fs::create_dir_all(&db_path).expect("create dir");
    std::fs::write(db_path.join("pastes"), b"legacy").expect("seed legacy artifact");

    let err = match open_test_database_result(db_path.to_str().expect("path")) {
        Ok(_) => panic!("legacy sled layout without data.redb should fail"),
        Err(err) => err,
    };
    match err {
        AppError::StorageMessage(message) => {
            assert!(
                message.contains("legacy sled"),
                "error should describe legacy sled detection: {}",
                message
            );
            assert!(
                message.contains(REDB_FILE_NAME),
                "error should mention expected redb file: {}",
                message
            );
        }
        other => panic!("unexpected error variant: {:?}", other),
    }
}

#[test]
fn database_new_ignores_unrelated_lock_files_when_data_redb_missing() {
    let temp_dir = TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("non-legacy-db");
    std::fs::create_dir_all(&db_path).expect("create dir");
    std::fs::write(db_path.join("random.lock"), b"not-sled").expect("seed lock artifact");

    let db = open_test_database(db_path.to_str().expect("path"));
    drop(db);

    assert!(
        db_path.join(REDB_FILE_NAME).exists(),
        "database should initialize data.redb when no legacy sled markers are present"
    );
}

#[test]
fn database_new_allows_startup_when_data_redb_exists() {
    let (_temp_dir, db_path_str) = setup_temp_db_path("db");
    let db = open_test_database(&db_path_str);
    drop(db);

    // Add legacy-looking artifacts; `data.redb` still exists and should win.
    let db_path = std::path::Path::new(&db_path_str);
    std::fs::write(db_path.join("pastes"), b"legacy").expect("seed legacy artifact");
    open_test_database(&db_path_str);
}
