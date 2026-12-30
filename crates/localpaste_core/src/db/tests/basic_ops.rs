//! Basic database CRUD tests.

use super::*;
use crate::db::tables::{FOLDERS, PASTES, PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META};
use crate::env::{env_lock, EnvGuard};
use redb::ReadableDatabase;
use std::time::Duration;

fn create_source_with_manual_language_snapshot(
    db: &Database,
    initial_content: &str,
    name: &str,
    snapshot_content: &str,
) -> (String, u64) {
    let source = Paste::new(initial_content.to_string(), name.to_string());
    let source_id = source.id.clone();
    db.pastes.create(&source).expect("create source");
    update_existing_paste(
        db,
        &source_id,
        update_request(None, None, Some("python"), Some(true)),
        "set manual language",
    );
    update_existing_paste(
        db,
        &source_id,
        update_request(Some(snapshot_content), None, None, None),
        "create historical snapshot",
    );

    let version_id = db
        .pastes
        .list_versions(&source_id, Some(1))
        .expect("list versions")
        .expect("source exists")[0]
        .version_id_ms;
    (source_id, version_id)
}

#[test]
fn test_create_database_and_flush_noop() {
    let (db, _temp) = setup_test_db();
    assert!(db.flush().is_ok());
}

#[test]
fn from_shared_reuses_folder_transaction_lock_for_same_shared_db() {
    let (db, _temp) = setup_test_db();
    let shared = db.db.clone();

    let handle_a = Database::from_shared(shared.clone()).expect("from_shared handle A");
    let handle_b = Database::from_shared(shared).expect("from_shared handle B");

    assert!(
        Arc::ptr_eq(&db.folder_txn_lock, &handle_a.folder_txn_lock),
        "Database::new and Database::from_shared handles over the same Arc<Database> must share folder transaction lock"
    );
    assert!(
        Arc::ptr_eq(&handle_a.folder_txn_lock, &handle_b.folder_txn_lock),
        "from_shared handles over the same Arc<Database> must share folder transaction lock"
    );
}

#[test]
fn database_new_uses_default_version_settings_on_invalid_env_in_permissive_callers() {
    let _lock = env_lock().lock().expect("env lock");

    {
        let (db, _temp_dir) = with_db_init_test_lock(|| {
            let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "invalid");
            let temp_dir = tempfile::TempDir::new().expect("temp dir");
            let db_path = temp_dir.path().join("db");
            let db = Database::new(db_path.to_str().expect("db path")).expect("db");
            (db, temp_dir)
        });
        assert_eq!(
            db.pastes.version_interval_secs(),
            crate::constants::DEFAULT_PASTE_VERSION_INTERVAL_SECS
        );
    }

    {
        let (db, _temp_dir) = with_db_init_test_lock(|| {
            let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "invalid");
            let temp_dir = tempfile::TempDir::new().expect("temp dir");
            let db_path = temp_dir.path().join("db");
            let db = Database::new(db_path.to_str().expect("db path")).expect("db");
            (db, temp_dir)
        });
        assert_eq!(
            db.pastes.version_retention_limit(),
            crate::constants::DEFAULT_PASTE_VERSION_RETENTION_LIMIT
        );
    }
}

#[test]
fn paste_create_get_update_delete_roundtrip() {
    let (db, _temp) = setup_test_db();

    let paste = Paste::new("Test content".to_string(), "test-paste".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    let retrieved = db
        .pastes
        .get(&paste_id)
        .expect("get")
        .expect("paste should exist");
    assert_eq!(retrieved.content, "Test content");
    assert_eq!(retrieved.id, paste_id);

    let update = update_request(Some("Updated"), Some("updated-name"), None, None);
    let updated = update_existing_paste(&db, &paste_id, update, "update");
    assert_eq!(updated.content, "Updated");
    assert_eq!(updated.name, "updated-name");

    assert!(db.pastes.delete(&paste_id, None).expect("delete"));
    assert!(db.pastes.get(&paste_id).expect("get").is_none());
}

#[test]
fn create_starts_without_stored_version_snapshots() {
    let (db, _temp) = setup_test_db();
    let paste = Paste::new("hello".to_string(), "initial-version".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    let versions = db
        .pastes
        .list_versions(&paste_id, None)
        .expect("list versions")
        .expect("paste should exist");
    assert!(
        versions.is_empty(),
        "new paste should have no historical snapshots until first content change"
    );
}

#[test]
fn content_update_respects_version_interval_and_hash_dedupe() {
    let _lock = env_lock().lock().expect("env lock");
    let (db, _temp) = with_db_init_test_lock(|| {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "3600");
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("db");
        (db, temp_dir)
    });

    let paste = Paste::new(String::new(), "interval-gate".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v1"), None, None, None),
        "first save from an empty paste",
    );
    assert!(db
        .pastes
        .list_versions(&paste_id, None)
        .expect("list versions")
        .expect("paste exists")
        .is_empty());

    let updated = update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v2"), None, None, None),
        "content update",
    );
    assert_eq!(updated.content, "v2");

    let versions_after_fast_update = db
        .pastes
        .list_versions(&paste_id, None)
        .expect("list versions")
        .expect("paste exists");
    assert_eq!(
        versions_after_fast_update.len(),
        1,
        "first replacement of a nonempty body should archive that body"
    );
    let snapshot = db
        .pastes
        .get_version(&paste_id, versions_after_fast_update[0].version_id_ms)
        .expect("load snapshot")
        .expect("snapshot exists");
    assert_eq!(snapshot.content, "v1");

    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v3"), None, None, None),
        "second replacement within the interval",
    );

    let _same_content = update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v3"), None, None, None),
        "same-content update",
    );
    let versions_after_same_content = db
        .pastes
        .list_versions(&paste_id, None)
        .expect("list versions")
        .expect("paste exists");
    assert_eq!(
        versions_after_same_content, versions_after_fast_update,
        "fast and hash-equal updates must not create snapshots"
    );
}

#[test]
fn content_update_archives_middle_version_after_wait_since_last_archive() {
    let _lock = env_lock().lock().expect("env lock");
    let (db, _temp) = with_db_init_test_lock(|| {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("db");
        (db, temp_dir)
    });

    let paste = Paste::new("v1".to_string(), "interval-middle-version".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v2"), None, None, None),
        "update to v2",
    );

    std::thread::sleep(Duration::from_millis(1100));

    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v3"), None, None, None),
        "update to v3",
    );

    let versions = db
        .pastes
        .list_versions(&paste_id, None)
        .expect("list versions")
        .expect("paste exists");
    assert_eq!(
        versions.len(),
        2,
        "later edit after the version interval should archive the outgoing middle version"
    );

    let newest = db
        .pastes
        .get_version(&paste_id, versions[0].version_id_ms)
        .expect("load newest version")
        .expect("newest version exists");
    let oldest = db
        .pastes
        .get_version(&paste_id, versions[1].version_id_ms)
        .expect("load oldest version")
        .expect("oldest version exists");
    assert_eq!(newest.content, "v2");
    assert_eq!(oldest.content, "v1");
}

#[test]
fn content_update_prunes_versions_past_retention_limit() {
    let _lock = env_lock().lock().expect("env lock");
    let (db, _temp) = with_db_init_test_lock(|| {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
        let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "2");
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("db");
        (db, temp_dir)
    });

    let paste = Paste::new("v1".to_string(), "retention-direct".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v2"), None, None, None),
        "update to v2",
    );
    let pruned_version_id = db
        .pastes
        .list_versions(&paste_id, Some(1))
        .expect("list versions after first update")
        .expect("paste exists")[0]
        .version_id_ms;

    std::thread::sleep(Duration::from_millis(1100));
    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v3"), None, None, None),
        "update to v3",
    );

    std::thread::sleep(Duration::from_millis(1100));
    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v4"), None, None, None),
        "update to v4",
    );

    let versions = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list versions")
        .expect("paste exists");
    assert_eq!(versions.len(), 2);

    let newest = db
        .pastes
        .get_version(&paste_id, versions[0].version_id_ms)
        .expect("load newest version")
        .expect("newest version exists");
    let older_retained = db
        .pastes
        .get_version(&paste_id, versions[1].version_id_ms)
        .expect("load older retained version")
        .expect("older retained version exists");
    assert_eq!(newest.content, "v3");
    assert_eq!(older_retained.content, "v2");
    assert!(
        db.pastes
            .get_version(&paste_id, pruned_version_id)
            .expect("load pruned version")
            .is_none(),
        "pruned metadata/content should no longer be addressable"
    );
}

#[test]
fn reset_hard_prunes_newer_versions() {
    let _lock = env_lock().lock().expect("env lock");
    let (db, _temp) = with_db_init_test_lock(|| {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("db");
        (db, temp_dir)
    });

    let paste = Paste::new("v1".to_string(), "reset-hard".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    std::thread::sleep(Duration::from_millis(1100));
    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v2"), None, None, None),
        "update to v2",
    );
    std::thread::sleep(Duration::from_millis(1100));
    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v3"), None, None, None),
        "update to v3",
    );

    let versions_before_reset = db
        .pastes
        .list_versions(&paste_id, None)
        .expect("list versions")
        .expect("paste exists");
    assert!(
        versions_before_reset.len() >= 2,
        "expected at least two snapshots before reset"
    );
    let oldest_version_id = versions_before_reset.last().expect("oldest").version_id_ms;

    let reset = db
        .pastes
        .reset_hard_to_version(&paste_id, oldest_version_id, usize::MAX)
        .expect("reset hard")
        .expect("paste should exist");
    assert_eq!(reset.content, "v1");

    let versions_after_reset = db
        .pastes
        .list_versions(&paste_id, None)
        .expect("list versions")
        .expect("paste exists");
    assert!(
        versions_after_reset.is_empty(),
        "reset target becomes live head, so stored history keeps only older snapshots"
    );

    let current = db
        .pastes
        .get(&paste_id)
        .expect("get current")
        .expect("paste exists");
    assert_eq!(current.content, "v1");
}

#[test]
fn delete_removes_version_rows() {
    let (db, _temp) = setup_test_db();
    let paste = Paste::new("delete-me".to_string(), "delete-versions".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");
    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("delete-me-updated"), None, None, None),
        "create snapshot before delete",
    );

    let versions = db
        .pastes
        .list_versions(&paste_id, None)
        .expect("list versions")
        .expect("paste exists");
    let version_id = versions[0].version_id_ms;

    assert!(db.pastes.delete(&paste_id, None).expect("delete"));
    assert!(
        db.pastes
            .list_versions(&paste_id, None)
            .expect("list versions after delete")
            .is_none(),
        "deleted paste should have no version listing"
    );

    let read_txn = db.db.begin_read().expect("begin read");
    let versions_meta = read_txn
        .open_table(PASTE_VERSIONS_META)
        .expect("open versions meta");
    let versions_content = read_txn
        .open_table(PASTE_VERSIONS_CONTENT)
        .expect("open versions content");
    assert!(versions_meta
        .get(paste_id.as_str())
        .expect("get versions meta")
        .is_none());
    assert!(versions_content
        .get((paste_id.as_str(), version_id))
        .expect("get versions content")
        .is_none());
}

#[test]
fn delete_does_not_require_version_content_payloads() {
    let (db, _temp) = setup_test_db();
    let paste = Paste::new(
        "delete-me".to_string(),
        "delete-missing-version-content".to_string(),
    );
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");
    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("delete-me-updated"), None, None, None),
        "create snapshot before delete",
    );

    let version_id = db
        .pastes
        .list_versions(&paste_id, Some(1))
        .expect("list versions")
        .expect("paste exists")[0]
        .version_id_ms;
    let write_txn = db.db.begin_write().expect("begin write");
    {
        let mut versions_content = write_txn
            .open_table(PASTE_VERSIONS_CONTENT)
            .expect("open versions content");
        let removed = versions_content
            .remove((paste_id.as_str(), version_id))
            .expect("remove version content");
        assert!(removed.is_some());
    }
    write_txn.commit().expect("commit missing content row");

    assert!(db.pastes.delete(&paste_id, None).expect("delete"));
    assert!(
        db.pastes
            .list_versions(&paste_id, None)
            .expect("list versions after delete")
            .is_none(),
        "deleted paste should have no version listing"
    );

    let read_txn = db.db.begin_read().expect("begin read");
    let versions_meta = read_txn
        .open_table(PASTE_VERSIONS_META)
        .expect("open versions meta");
    assert!(versions_meta
        .get(paste_id.as_str())
        .expect("get versions meta")
        .is_none());
}

#[test]
fn duplicate_from_version_creates_new_paste_with_snapshot_content() {
    let (db, _temp) = setup_test_db();
    let (source_id, version_id) =
        create_source_with_manual_language_snapshot(&db, "alpha", "source", "beta");

    let duplicate = db
        .pastes
        .duplicate_from_version(&source_id, version_id, usize::MAX, Some("copy".to_string()))
        .expect("duplicate")
        .expect("duplicate should be created");
    assert_eq!(duplicate.name, "copy");
    assert_eq!(duplicate.content, "alpha");
    assert_eq!(duplicate.language.as_deref(), Some("python"));
    assert!(duplicate.language_is_manual);
    assert_ne!(duplicate.id, source_id);
}

#[test]
fn reset_hard_restores_snapshot_language_state() {
    let (db, _temp) = setup_test_db();
    let (source_id, version_id) =
        create_source_with_manual_language_snapshot(&db, "one", "reset-language", "two");
    update_existing_paste(
        &db,
        &source_id,
        update_request(None, None, Some("rust"), Some(true)),
        "mutate language after snapshot",
    );

    let reset = db
        .pastes
        .reset_hard_to_version(&source_id, version_id, usize::MAX)
        .expect("reset")
        .expect("source exists");
    assert_eq!(reset.content, "one");
    assert_eq!(reset.language.as_deref(), Some("python"));
    assert!(reset.language_is_manual);
}

#[test]
fn reset_hard_restores_auto_language_state_without_redetecting() {
    let (db, _temp) = setup_test_db();
    let source = Paste::new(
        "just plain text".to_string(),
        "reset-auto-language".to_string(),
    );
    let source_id = source.id.clone();
    db.pastes.create(&source).expect("create source");

    update_existing_paste(
        &db,
        &source_id,
        update_request(Some("still plain words"), None, None, Some(false)),
        "create auto-language historical snapshot",
    );
    update_existing_paste(
        &db,
        &source_id,
        update_request(None, None, Some("rust"), Some(true)),
        "mutate language after snapshot",
    );

    let version_id = db
        .pastes
        .list_versions(&source_id, Some(1))
        .expect("list versions")
        .expect("source exists")[0]
        .version_id_ms;

    let reset = db
        .pastes
        .reset_hard_to_version(&source_id, version_id, usize::MAX)
        .expect("reset")
        .expect("source exists");
    assert_eq!(reset.content, "just plain text");
    assert_eq!(reset.language, None);
    assert!(!reset.language_is_manual);
}

#[test]
fn duplicate_from_version_rejects_snapshot_exceeding_size_limit_without_creating_row() {
    let (db, _temp) = setup_test_db();
    let source = Paste::new("12345".to_string(), "source".to_string());
    let source_id = source.id.clone();
    db.pastes.create(&source).expect("create source");
    update_existing_paste(
        &db,
        &source_id,
        update_request(Some("x"), None, None, None),
        "create historical snapshot",
    );

    let version_id = db
        .pastes
        .list_versions(&source_id, Some(1))
        .expect("list versions")
        .expect("source exists")[0]
        .version_id_ms;

    let err = db
        .pastes
        .duplicate_from_version(&source_id, version_id, 4, Some("copy".to_string()))
        .expect_err("oversized historical snapshot should be rejected");
    assert!(
        matches!(err, AppError::BadRequest(ref message) if message.contains("maximum of 4 bytes")),
        "unexpected duplicate size-limit error: {}",
        err
    );

    let stored = db
        .pastes
        .list_canonical_ids_batch(10, None)
        .expect("list pastes");
    assert_eq!(
        stored.len(),
        1,
        "failed duplicate must not create a new paste"
    );
    assert_eq!(stored[0], source_id);
}

#[test]
fn reset_hard_rejects_snapshot_exceeding_size_limit_without_mutating_head() {
    let (db, _temp) = setup_test_db();
    let source = Paste::new("12345".to_string(), "source".to_string());
    let source_id = source.id.clone();
    db.pastes.create(&source).expect("create source");
    update_existing_paste(
        &db,
        &source_id,
        update_request(Some("x"), None, None, None),
        "create historical snapshot",
    );

    let versions_before_reset = db
        .pastes
        .list_versions(&source_id, Some(1))
        .expect("list versions")
        .expect("source exists");
    let version_id = versions_before_reset[0].version_id_ms;

    let err = db
        .pastes
        .reset_hard_to_version(&source_id, version_id, 4)
        .expect_err("oversized historical snapshot should be rejected");
    assert!(
        matches!(err, AppError::BadRequest(ref message) if message.contains("maximum of 4 bytes")),
        "unexpected reset size-limit error: {}",
        err
    );

    let current = db
        .pastes
        .get(&source_id)
        .expect("get current")
        .expect("source exists");
    assert_eq!(
        current.content, "x",
        "failed reset must leave current head intact"
    );

    let versions_after_reset = db
        .pastes
        .list_versions(&source_id, Some(1))
        .expect("list versions after failed reset")
        .expect("source exists");
    assert_eq!(
        versions_after_reset.len(),
        versions_before_reset.len(),
        "failed reset must preserve historical snapshots"
    );
    assert_eq!(versions_after_reset[0].version_id_ms, version_id);
}

#[test]
fn diff_reports_equal_and_changed_content() {
    let (db, _temp) = setup_test_db();
    let left = Paste::new("same\n".to_string(), "left".to_string());
    let right = Paste::new("different\n".to_string(), "right".to_string());
    let left_id = left.id.clone();
    let right_id = right.id.clone();
    db.pastes.create(&left).expect("create left");
    db.pastes.create(&right).expect("create right");

    let equal = db
        .pastes
        .diff(&crate::diff::DiffRequest {
            left: crate::diff::DiffRef {
                paste_id: left_id.clone(),
                version_id_ms: None,
            },
            right: crate::diff::DiffRef {
                paste_id: left_id.clone(),
                version_id_ms: None,
            },
        })
        .expect("diff equal")
        .expect("resolved");
    assert!(equal.equal);
    assert!(equal.unified.is_empty());

    let changed = db
        .pastes
        .diff(&crate::diff::DiffRequest {
            left: crate::diff::DiffRef {
                paste_id: left_id.clone(),
                version_id_ms: None,
            },
            right: crate::diff::DiffRef {
                paste_id: right_id.clone(),
                version_id_ms: None,
            },
        })
        .expect("diff changed")
        .expect("resolved");
    assert!(!changed.equal);
    assert!(!changed.unified.is_empty());

    let changed_equal = db
        .pastes
        .equal(&crate::diff::DiffRequest {
            left: crate::diff::DiffRef {
                paste_id: left_id.clone(),
                version_id_ms: None,
            },
            right: crate::diff::DiffRef {
                paste_id: right_id.clone(),
                version_id_ms: None,
            },
        })
        .expect("equal changed")
        .expect("resolved");
    assert!(!changed_equal.equal);

    let matching_equal = db
        .pastes
        .equal(&crate::diff::DiffRequest {
            left: crate::diff::DiffRef {
                paste_id: right_id.clone(),
                version_id_ms: None,
            },
            right: crate::diff::DiffRef {
                paste_id: right_id,
                version_id_ms: None,
            },
        })
        .expect("equal same")
        .expect("resolved");
    assert!(matching_equal.equal);
}

#[test]
fn paste_create_rejects_duplicate_id_without_overwrite() {
    let (db, _temp) = setup_test_db();

    let mut original = Paste::new("original".to_string(), "first".to_string());
    original.id = "duplicate-create-id".to_string();
    db.pastes.create(&original).expect("create original");

    let mut conflicting = Paste::new("conflicting".to_string(), "second".to_string());
    conflicting.id = original.id.clone();
    let err = db
        .pastes
        .create(&conflicting)
        .expect_err("duplicate id create must fail");
    assert!(
        matches!(err, AppError::StorageMessage(ref message) if message.contains("already exists")),
        "unexpected duplicate-create error: {}",
        err
    );

    let stored = db
        .pastes
        .get(&original.id)
        .expect("lookup")
        .expect("existing paste should remain");
    assert_eq!(stored.content, "original");
    assert_eq!(stored.name, "first");
}

#[test]
fn folder_crud_and_duplicate_rejection() {
    let (db, _temp) = setup_test_db();

    let folder = Folder::new("Test Folder".to_string());
    let folder_id = folder.id.clone();
    db.folders.create(&folder).expect("create");

    let retrieved = db.folders.get(&folder_id).expect("get");
    assert!(retrieved.is_some());
    assert_eq!(retrieved.expect("folder").name, "Test Folder");

    let list = db.folders.list().expect("list");
    assert_eq!(list.len(), 1);

    let mut duplicate = Folder::new("Other".to_string());
    duplicate.id = folder_id.clone();
    let err = db
        .folders
        .create(&duplicate)
        .expect_err("duplicate folder id create must fail");
    assert!(matches!(err, AppError::StorageMessage(_)));

    assert!(db.folders.delete(&folder_id).expect("delete"));
    assert!(db.folders.get(&folder_id).expect("get").is_none());
}

#[test]
fn clear_delete_markers_resets_table_and_allows_reuse() {
    let (db, _temp) = setup_test_db();
    let folder = Folder::new("marker-folder".to_string());
    let folder_id = folder.id.clone();
    db.folders.create(&folder).expect("create folder");

    db.folders.mark_deleting(&folder_id).expect("mark deleting");
    assert!(
        db.folders.is_delete_marked(&folder_id).expect("is marked"),
        "marker should exist before clear"
    );

    db.folders.clear_delete_markers().expect("clear markers");
    assert!(
        !db.folders
            .is_delete_marked(&folder_id)
            .expect("is unmarked"),
        "marker should be cleared"
    );

    db.folders
        .mark_deleting(&folder_id)
        .expect("re-mark deleting after clear");
    assert!(
        db.folders.is_delete_marked(&folder_id).expect("re-marked"),
        "delete-marker table should remain usable after clear"
    );
}

#[test]
fn language_mode_transitions_cover_auto_and_manual_lock_behaviors() {
    let (db, _temp) = setup_test_db();
    let paste = Paste::new(
        "fn main() {\n    let x = 5;\n    println!(\"hello\");\n}".to_string(),
        "lang".to_string(),
    );
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    let set_manual = update_request(None, None, Some("python"), Some(true));
    let manual = update_existing_paste(&db, &paste_id, set_manual, "manual update");
    assert_eq!(manual.language.as_deref(), Some("python"));
    assert!(
        manual.language_is_manual,
        "language should be manual after override"
    );

    let switch_back_to_auto = update_request(None, None, None, Some(false));
    let auto = update_existing_paste(&db, &paste_id, switch_back_to_auto, "switch to auto");
    assert!(
        auto.language.is_none(),
        "auto toggle should clear resolved language"
    );
    assert!(
        !auto.language_is_manual,
        "language should be pending auto-detect after switch"
    );

    for content in [
        "fn main() {\n    println!(\"hi\");\n}",
        "fn main() { println!(\"this one-line source has more than sixty-four characters\"); }",
    ] {
        let short_edit = update_request(Some(content), None, None, None);
        let pending = update_existing_paste(&db, &paste_id, short_edit, "short content update");
        assert!(pending.language.is_none() && !pending.language_is_manual);
    }

    let auto_detect_and_lock = update_request(
        Some("def main():\n    import sys\n    print('hello from LocalPaste', sys.version)"),
        None,
        None,
        None,
    );
    let redetected = update_existing_paste(&db, &paste_id, auto_detect_and_lock, "content update");
    assert_eq!(redetected.language.as_deref(), Some("python"));
    assert!(
        redetected.language_is_manual,
        "auto detect should lock once a concrete language is resolved"
    );
    let locked = update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("fn main() {}"), None, None, None),
        "content update after detection locks",
    );
    assert_eq!(locked.language.as_deref(), Some("python"));
    assert!(locked.language_is_manual);

    let auto_with_resolved_language = Paste::new_with_language(
        "fn main() {\n    println!(\"hello\");\n}".to_string(),
        "auto-resolved".to_string(),
        Some("rust".to_string()),
        false,
    );
    let auto_with_resolved_language_id = auto_with_resolved_language.id.clone();
    db.pastes
        .create(&auto_with_resolved_language)
        .expect("create auto resolved");
    let metadata_update_while_auto = update_request(None, Some("auto-renamed"), None, Some(false));
    let auto_after_metadata_update = update_existing_paste(
        &db,
        &auto_with_resolved_language_id,
        metadata_update_while_auto,
        "metadata update while already auto",
    );
    assert_eq!(
        auto_after_metadata_update.language.as_deref(),
        Some("rust"),
        "auto metadata updates should not clear existing resolved language"
    );
    assert!(
        !auto_after_metadata_update.language_is_manual,
        "metadata update should keep auto mode when already auto"
    );

    let lock_paste = Paste::new(
        "name: alpha\nvalue: 1\n".to_string(),
        "lang-lock".to_string(),
    );
    let lock_paste_id = lock_paste.id.clone();
    db.pastes.create(&lock_paste).expect("create");

    let set_manual = update_request(None, None, Some("markdown"), Some(true));
    let manual = update_existing_paste(&db, &lock_paste_id, set_manual, "set manual");
    assert_eq!(manual.language.as_deref(), Some("markdown"));
    assert!(manual.language_is_manual);

    let content_update = update_request(
        Some("---\nkey: value\nnested:\n  - one\n"),
        None,
        None,
        None,
    );
    let updated = update_existing_paste(&db, &lock_paste_id, content_update, "content update");

    assert_eq!(
        updated.language.as_deref(),
        Some("markdown"),
        "manual language should persist across content edits"
    );
    assert!(updated.language_is_manual);
}

#[test]
fn corrupt_rows_surface_serialization_errors_without_removal() {
    let (db, _temp) = setup_test_db();

    let write_txn = db.db.begin_write().expect("begin write");
    {
        let mut folders = write_txn.open_table(FOLDERS).expect("open folders");
        folders
            .insert("corrupt-folder", b"not-a-folder".as_slice())
            .expect("insert corrupt folder");

        let mut pastes = write_txn.open_table(PASTES).expect("open pastes");
        pastes
            .insert("corrupt-paste", b"not-a-paste".as_slice())
            .expect("insert corrupt paste");
    }
    write_txn.commit().expect("commit");

    let folder_update =
        db.folders
            .update("corrupt-folder", "renamed".to_string(), Some(String::new()));
    assert!(matches!(folder_update, Err(AppError::Serialization(_))));

    let paste_update = db.pastes.update(
        "corrupt-paste",
        update_request(Some("x"), None, None, None),
        None,
    );
    assert!(matches!(paste_update, Err(AppError::Serialization(_))));

    let read_txn = db.db.begin_read().expect("begin read");
    let folders = read_txn.open_table(FOLDERS).expect("open folders");
    let pastes = read_txn.open_table(PASTES).expect("open pastes");
    assert!(folders.get("corrupt-folder").expect("folder get").is_some());
    assert!(pastes.get("corrupt-paste").expect("paste get").is_some());
}
