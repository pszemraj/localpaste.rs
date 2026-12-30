//! Database tests for version retention configuration boundaries.

use super::*;
use crate::env::{env_lock, EnvGuard};
use std::time::Duration;

#[test]
fn default_history_keeps_rapidly_replaced_bodies_across_reopen() {
    let _env = env_lock().lock().unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().to_str().unwrap();
    let db = with_db_init_test_lock(|| {
        let _interval = EnvGuard::remove("LOCALPASTE_VERSION_INTERVAL_SECS");
        let _legacy = EnvGuard::remove("LOCALPASTE_PASTE_VERSION_INTERVAL_SECS");
        let _limit = EnvGuard::remove("LOCALPASTE_VERSION_RETENTION_LIMIT");
        Database::new(path).unwrap()
    });
    assert_eq!(db.paste_version_retention_limit(), 1_000);
    let initial = Paste::new("first paragraph".into(), "notes".into());
    let full = "first paragraph\n\nsecond paragraph";
    db.pastes.create(&initial).unwrap();
    for body in [full, "oops"] {
        update_existing_paste(
            &db,
            &initial.id,
            update_request(Some(body), None, None, None),
            "apply an immediate edit",
        );
    }
    drop(db);
    let reopened = with_db_init_test_lock(|| Database::new(path).unwrap());
    let versions = reopened
        .pastes
        .list_versions(&initial.id, None)
        .unwrap()
        .unwrap();
    assert_eq!(versions.len(), 2);
    let restored = reopened
        .pastes
        .get_version(&initial.id, versions[0].version_id_ms)
        .unwrap()
        .unwrap();
    assert_eq!(restored.content, full);
}

#[test]
fn incremental_edits_keep_older_snapshots_and_archive_the_final_overwrite() {
    let _env = env_lock().lock().unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().to_str().unwrap();
    let _limit = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "20");
    let _interval = EnvGuard::remove("LOCALPASTE_VERSION_INTERVAL_SECS");
    let _legacy = EnvGuard::remove("LOCALPASTE_PASTE_VERSION_INTERVAL_SECS");
    let original = Paste::new("old 0".into(), "article".into());
    let id = &original.id;
    let edit = |db: &Database, body: &str| {
        update_existing_paste(db, id, update_request(Some(body), None, None, None), "edit");
    };
    let db = with_db_init_test_lock(|| {
        let _every = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "0");
        Database::new(path).unwrap()
    });
    db.pastes.create(&original).unwrap();
    for i in 1..=15 {
        edit(&db, &format!("old {i}"));
    }
    let old = db.pastes.list_versions(id, None).unwrap().unwrap();
    assert_eq!(old.len(), 15);
    drop(db);

    let db = with_db_init_test_lock(|| Database::new(path).unwrap());
    let mut body = "café\n".repeat(2048);
    edit(&db, &body);
    for _ in 0..25 {
        body.insert(6, '🙂');
        edit(&db, &body);
    }
    let command = format!("cargo run --example demo\n{body}");
    edit(&db, &command);
    let final_body = format!("python train.py\n{body}");
    edit(&db, &final_body);
    edit(&db, "oops");
    drop(db);
    let db = with_db_init_test_lock(|| Database::new(path).unwrap());
    let versions = db.pastes.list_versions(id, None).unwrap().unwrap();
    assert_eq!(versions.len(), 18);
    assert_eq!(
        versions.last().unwrap().version_id_ms,
        old.last().unwrap().version_id_ms
    );
    for (version, expected) in versions.iter().zip([final_body, command]) {
        assert_eq!(
            db.pastes
                .get_version(id, version.version_id_ms)
                .unwrap()
                .unwrap()
                .content,
            expected
        );
    }
}

#[test]
fn restoring_a_cleared_paste_keeps_the_latest_nonempty_edits() {
    let _env = env_lock().lock().unwrap();
    let (_dir, path) = crate::test_support::setup_temp_db_path("restore");
    let db = with_db_init_test_lock(|| {
        let _interval = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "0");
        let _limit = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "2");
        Database::new(&path).unwrap()
    });
    let paste = Paste::new("A".into(), "restore after clear".into());
    let id = &paste.id;
    db.pastes.create(&paste).unwrap();
    let edit = |body| {
        let request = update_request(Some(body), None, None, None);
        update_existing_paste(&db, id, request, "edit")
    };
    edit("");
    let target = db.pastes.list_versions(id, None).unwrap().unwrap()[0].version_id_ms;
    let restored = db.pastes.restore_version(id, target, 10, None).unwrap();
    assert_eq!(restored.unwrap().content, "A");
    edit("B");
    edit("C");
    drop(db);
    let db = open_test_database(&path);
    let versions = db.pastes.list_versions(id, None).unwrap().unwrap();
    assert_eq!(versions.len(), 2);
    for (v, expected) in versions.iter().zip(["B", "A"]) {
        let record = db.pastes.get_version(id, v.version_id_ms).unwrap().unwrap();
        assert_eq!(record.content, expected);
    }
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
fn content_update_prunes_versions_to_single_retained_snapshot() {
    let _lock = env_lock().lock().expect("env lock");
    let (db, _temp) = with_db_init_test_lock(|| {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
        let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "1");
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("db");
        (db, temp_dir)
    });

    let paste = Paste::new("v1".to_string(), "retention-single".to_string());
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
        .list_versions(&paste_id, Some(10))
        .expect("list versions")
        .expect("paste exists");
    assert_eq!(versions.len(), 1);

    let retained = db
        .pastes
        .get_version(&paste_id, versions[0].version_id_ms)
        .expect("load retained version")
        .expect("retained version exists");
    assert_eq!(retained.content, "v2");
}

#[test]
fn lowered_retention_limit_prunes_existing_history_on_next_write_without_new_snapshot() {
    let _lock = env_lock().lock().expect("env lock");
    let temp_dir = tempfile::TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("db");
    let db_path_str = db_path.to_str().expect("db path");
    let paste_id = {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
        let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "10");
        let db = with_db_init_test_lock(|| Database::new(db_path_str).expect("db"));
        let paste = Paste::new("v1".to_string(), "retention-lowered".to_string());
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
            .expect("list seeded versions")
            .expect("paste exists");
        assert_eq!(versions.len(), 3);
        paste_id
    };

    let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", &u64::MAX.to_string());
    let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "2");
    let db = with_db_init_test_lock(|| Database::new(db_path_str).expect("reopen db"));
    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v5"), None, None, None),
        "update below interval after lowered limit",
    );

    let current = db
        .pastes
        .get(&paste_id)
        .expect("load current")
        .expect("paste exists");
    assert_eq!(current.content, "v5");
    let versions = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list pruned versions")
        .expect("paste exists");
    assert_eq!(
        versions.len(),
        2,
        "lowered retention should prune even when no new snapshot is recorded"
    );
    let newest = db
        .pastes
        .get_version(&paste_id, versions[0].version_id_ms)
        .expect("load newest retained")
        .expect("newest retained exists");
    assert_eq!(newest.content, "v3");
}

#[test]
fn lowered_retention_limit_prunes_folder_move_history_without_new_snapshot() {
    let _lock = env_lock().lock().expect("env lock");
    let temp_dir = tempfile::TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("db");
    let db_path_str = db_path.to_str().expect("db path");
    let (paste_id, old_folder_id, new_folder_id) = {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
        let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "10");
        let db = with_db_init_test_lock(|| Database::new(db_path_str).expect("db"));

        let old_folder = Folder::new("old-folder".to_string());
        let old_folder_id = old_folder.id.clone();
        db.folders.create(&old_folder).expect("create old");

        let new_folder = Folder::new("new-folder".to_string());
        let new_folder_id = new_folder.id.clone();
        db.folders.create(&new_folder).expect("create new");

        let mut paste = Paste::new("v1".to_string(), "name".to_string());
        paste.folder_id = Some(old_folder_id.clone());
        let paste_id = paste.id.clone();
        TransactionOps::create_paste_with_folder(&db, &paste, &old_folder_id).expect("create");

        TransactionOps::move_paste_between_folders(
            &db,
            &paste_id,
            Some(new_folder_id.as_str()),
            UpdatePasteRequest {
                content: Some("v2".to_string()),
                name: None,
                language: None,
                language_is_manual: None,
                folder_id: Some(new_folder_id.clone()),
                tags: None,
            },
        )
        .expect("first move")
        .expect("paste exists");
        std::thread::sleep(Duration::from_millis(1100));
        TransactionOps::move_paste_between_folders(
            &db,
            &paste_id,
            Some(old_folder_id.as_str()),
            UpdatePasteRequest {
                content: Some("v3".to_string()),
                name: None,
                language: None,
                language_is_manual: None,
                folder_id: Some(old_folder_id.clone()),
                tags: None,
            },
        )
        .expect("second move")
        .expect("paste exists");
        std::thread::sleep(Duration::from_millis(1100));
        TransactionOps::move_paste_between_folders(
            &db,
            &paste_id,
            Some(new_folder_id.as_str()),
            UpdatePasteRequest {
                content: Some("v4".to_string()),
                name: None,
                language: None,
                language_is_manual: None,
                folder_id: Some(new_folder_id.clone()),
                tags: None,
            },
        )
        .expect("third move")
        .expect("paste exists");
        assert_eq!(
            db.pastes
                .list_versions(&paste_id, Some(10))
                .expect("list seeded versions")
                .expect("paste exists")
                .len(),
            3
        );
        (paste_id, old_folder_id, new_folder_id)
    };

    let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "3600");
    let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "2");
    let db = with_db_init_test_lock(|| Database::new(db_path_str).expect("reopen db"));
    TransactionOps::move_paste_between_folders(
        &db,
        &paste_id,
        Some(old_folder_id.as_str()),
        UpdatePasteRequest {
            content: Some("v5".to_string()),
            name: None,
            language: None,
            language_is_manual: None,
            folder_id: Some(old_folder_id.clone()),
            tags: None,
        },
    )
    .expect("move below interval after lowered limit")
    .expect("paste exists");

    let versions = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list pruned versions")
        .expect("paste exists");
    assert_eq!(
        versions.len(),
        2,
        "lowered retention should prune during folder moves even when no new snapshot is recorded"
    );
    let paste = db
        .pastes
        .get(&paste_id)
        .expect("load current")
        .expect("paste exists");
    assert_eq!(paste.content, "v5");
    assert_eq!(paste.folder_id.as_deref(), Some(old_folder_id.as_str()));
    assert_eq!(
        db.folders
            .get(&old_folder_id)
            .expect("old folder")
            .expect("old folder exists")
            .paste_count,
        1
    );
    assert_eq!(
        db.folders
            .get(&new_folder_id)
            .expect("new folder")
            .expect("new folder exists")
            .paste_count,
        0
    );
}

#[test]
fn retention_max_matches_serialized_metadata_model() {
    assert_eq!(crate::constants::MAX_PASTE_VERSION_RETENTION_LIMIT, 1_000);
}

#[test]
fn restore_archives_saved_head_and_draft_atomically_across_restart() {
    let _lock = env_lock().lock().expect("env lock");
    for limit in ["10", "1"] {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("db");
        let open = || {
            with_db_init_test_lock(|| {
                let _interval = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "3600");
                let _limit = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", limit);
                Database::new(path.to_str().unwrap()).unwrap()
            })
        };
        let db = open();
        let paste =
            Paste::new_with_language("A".into(), "original".into(), Some("rust".into()), true);
        let id = &paste.id;
        db.pastes.create(&paste).unwrap();
        let edit = |body| {
            update_existing_paste(
                &db,
                id,
                update_request(Some(body), None, None, None),
                "edit",
            )
        };
        edit("B");
        let target = db.pastes.list_versions(id, None).unwrap().unwrap()[0].version_id_ms;
        if limit == "10" {
            // Seed B inside the normal interval without sleeping.
            db.pastes
                .restore_version(id, target, 10, None)
                .unwrap()
                .unwrap();
        }
        edit("C");
        let draft = |body: &str| {
            Some(RestoreDraft {
                content: body.into(),
                language: None,
                language_is_manual: true,
                name: Some("renamed".into()),
                tags: Some(vec!["draft".into()]),
            })
        };
        let before = db.pastes.list_versions(id, None).unwrap().unwrap();
        assert!(db
            .pastes
            .restore_version(id, target, 1, draft("large"))
            .is_err());
        assert!(db
            .pastes
            .restore_version(id, 0, 1, draft("D"))
            .unwrap()
            .is_none());
        assert_eq!(db.pastes.get(id).unwrap().unwrap().content, "C");
        assert_eq!(
            db.pastes.list_versions(id, None).unwrap().unwrap().len(),
            before.len()
        );
        db.pastes
            .restore_version(id, target, 1, draft("D"))
            .unwrap()
            .unwrap();
        drop(db);
        let db = open();
        let head = db.pastes.get(id).unwrap().unwrap();
        assert_eq!(head.content, "A");
        assert_eq!(head.name, "renamed");
        assert_eq!(head.tags, ["draft"]);
        assert_eq!(head.language.as_deref(), Some("rust"));
        assert!(head.language_is_manual);
        let versions = db.pastes.list_versions(id, None).unwrap().unwrap();
        assert!(versions
            .windows(2)
            .all(|w| w[0].version_id_ms > w[1].version_id_ms));
        assert!(versions[0].language_is_manual && versions[0].language.is_none());
        let bodies = versions
            .iter()
            .map(|v| {
                db.pastes
                    .get_version(id, v.version_id_ms)
                    .unwrap()
                    .unwrap()
                    .content
            })
            .collect::<Vec<_>>();
        if limit == "1" {
            assert_eq!(bodies, ["D"]);
            assert!(db.pastes.get_version(id, target).unwrap().is_none());
        } else {
            assert_eq!(bodies, ["D", "C", "B", "A"]);
            db.pastes
                .restore_version(id, target, 1, None)
                .unwrap()
                .unwrap();
            assert_eq!(db.pastes.list_versions(id, None).unwrap().unwrap().len(), 4);
        }
    }
}

#[test]
fn restore_applies_metadata_draft_when_saved_body_exceeds_new_size_limit() {
    let _lock = env_lock().lock().expect("env lock");
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("db");
    let open = || {
        with_db_init_test_lock(|| {
            let _limit = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "2");
            Database::new(path.to_str().unwrap()).unwrap()
        })
    };
    let db = open();
    let paste = Paste::new_with_language("A".into(), "original".into(), Some("rust".into()), true);
    let id = &paste.id;
    db.pastes.create(&paste).unwrap();
    let saved_body = "body that was valid under the previous limit";
    update_existing_paste(
        &db,
        id,
        update_request(Some(saved_body), None, None, None),
        "save outgoing body",
    );
    let target = db.pastes.list_versions(id, None).unwrap().unwrap()[0].version_id_ms;
    db.pastes
        .restore_version(
            id,
            target,
            1,
            Some(RestoreDraft {
                content: saved_body.into(),
                language: Some("rust".into()),
                language_is_manual: true,
                name: Some("renamed".into()),
                tags: Some(vec!["kept".into()]),
            }),
        )
        .unwrap()
        .unwrap();
    drop(db);

    let db = open();
    let head = db.pastes.get(id).unwrap().unwrap();
    assert_eq!(head.content, "A");
    assert_eq!(head.name, "renamed");
    assert_eq!(head.tags, ["kept"]);
    let versions = db.pastes.list_versions(id, None).unwrap().unwrap();
    assert_eq!(
        versions.len(),
        2,
        "the metadata-only draft adds no duplicate body"
    );
    let saved = db
        .pastes
        .get_version(id, versions[0].version_id_ms)
        .unwrap()
        .unwrap();
    assert_eq!(saved.content, saved_body);
}

#[test]
fn hard_reset_prunes_surviving_older_versions_to_retention_limit() {
    let _lock = env_lock().lock().expect("env lock");
    let temp_dir = tempfile::TempDir::new().expect("temp dir");
    let db_path = temp_dir.path().join("db");
    let db_path_str = db_path.to_str().expect("db path");
    let (paste_id, reset_target) = {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
        let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "10");
        let db = with_db_init_test_lock(|| Database::new(db_path_str).expect("db"));

        let paste = Paste::new("v1".to_string(), "reset-retention".to_string());
        let paste_id = paste.id.clone();
        db.pastes.create(&paste).expect("create");
        for content in ["v2", "v3", "v4", "v5"] {
            update_existing_paste(
                &db,
                &paste_id,
                update_request(Some(content), None, None, None),
                "update seeded version",
            );
            std::thread::sleep(Duration::from_millis(1100));
        }

        let versions_before = db
            .pastes
            .list_versions(&paste_id, Some(10))
            .expect("list versions before reset")
            .expect("paste exists");
        assert_eq!(versions_before.len(), 4);
        let reset_target = versions_before[0].version_id_ms;
        (paste_id, reset_target)
    };

    let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
    let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "2");
    let db = with_db_init_test_lock(|| Database::new(db_path_str).expect("reopen db"));
    let versions_before = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list versions before preview")
        .expect("paste exists");
    assert_eq!(versions_before.len(), 4);
    let count = db
        .pastes
        .preview_hard_reset(&paste_id, reset_target, usize::MAX)
        .expect("preview hard reset")
        .expect("target exists");
    assert_eq!(
        count, 2,
        "the target and the oldest snapshot exceed retention"
    );
    assert_eq!(
        db.pastes.list_versions(&paste_id, Some(10)).unwrap(),
        Some(versions_before.clone())
    );
    assert_eq!(db.pastes.get(&paste_id).unwrap().unwrap().content, "v5");
    let reset = db
        .pastes
        .reset_hard_to_version(&paste_id, reset_target, usize::MAX)
        .expect("reset hard")
        .expect("paste exists");
    assert_eq!(reset.content, "v4");

    let versions_after = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list versions after reset")
        .expect("paste exists");
    assert_eq!(count, versions_before.len() - versions_after.len());
    assert_eq!(
        versions_after.len(),
        2,
        "reset target becomes current head, and older survivors are pruned to the lowered cap"
    );
    let retained = db
        .pastes
        .get_version(&paste_id, versions_after[0].version_id_ms)
        .expect("load retained older version")
        .expect("retained older version exists");
    assert_eq!(retained.content, "v3");
}

#[test]
fn restore_keeps_clean_head_recoverable() {
    let _lock = env_lock().lock().expect("env lock");
    let (db, _temp) = with_db_init_test_lock(|| {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "3600");
        let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "10");
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("db");
        (db, temp_dir)
    });

    let paste = Paste::new("v1".to_string(), "clean-reset".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");
    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("v2"), None, None, None),
        "update to v2",
    );
    let reset_target = db
        .pastes
        .list_versions(&paste_id, Some(1))
        .expect("list versions")
        .expect("paste exists")[0]
        .version_id_ms;

    let reset = db
        .pastes
        .restore_version(&paste_id, reset_target, usize::MAX, None)
        .expect("restore")
        .expect("paste exists");
    assert_eq!(reset.content, "v1");

    let versions_after_reset = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list versions after reset")
        .expect("paste exists");
    assert_eq!(versions_after_reset.len(), 2);

    let preserved_head = db
        .pastes
        .get_version(&paste_id, versions_after_reset[0].version_id_ms)
        .expect("load preserved head")
        .expect("preserved head exists");
    assert_eq!(preserved_head.content, "v2");
}

#[test]
fn restore_keeps_language_only_head_recoverable() {
    let _lock = env_lock().lock().expect("env lock");
    let (db, _temp) = with_db_init_test_lock(|| {
        let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "3600");
        let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "10");
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("db");
        (db, temp_dir)
    });

    let paste = Paste::new_with_language(
        "same text".to_string(),
        "language-only-reset".to_string(),
        Some("python".to_string()),
        true,
    );
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("temporary text"), None, None, None),
        "create reset target snapshot",
    );
    let reset_target = db
        .pastes
        .list_versions(&paste_id, Some(1))
        .expect("list versions")
        .expect("paste exists")[0]
        .version_id_ms;

    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("same text"), None, Some("rust"), Some(true)),
        "cycle content back with different language state",
    );

    let reset = db
        .pastes
        .restore_version(&paste_id, reset_target, usize::MAX, None)
        .expect("restore")
        .expect("paste exists");
    assert_eq!(reset.content, "same text");
    assert_eq!(reset.language.as_deref(), Some("python"));
    assert!(reset.language_is_manual);

    let versions_after_reset = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list versions after reset")
        .expect("paste exists");
    assert_eq!(
        versions_after_reset.len(),
        2,
        "language-only outgoing head should remain recoverable after reset"
    );

    let preserved_head = db
        .pastes
        .get_version(&paste_id, versions_after_reset[0].version_id_ms)
        .expect("load preserved language-only head")
        .expect("preserved language-only head exists");
    assert_eq!(preserved_head.content, "same text");
    assert_eq!(preserved_head.language.as_deref(), Some("rust"));
    assert!(preserved_head.language_is_manual);
}

#[test]
fn primary_version_interval_env_wins_over_legacy_alias_at_db_init() {
    let _lock = env_lock().lock().expect("env lock");
    let (db, _temp) = with_db_init_test_lock(|| {
        let _primary = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "3600");
        let _legacy = EnvGuard::set("LOCALPASTE_PASTE_VERSION_INTERVAL_SECS", "1");
        let _limit_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "10");
        let temp_dir = tempfile::TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("db");
        (db, temp_dir)
    });

    let paste = Paste::new("v1".to_string(), "interval-precedence".to_string());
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
        .list_versions(&paste_id, Some(10))
        .expect("list versions")
        .expect("paste exists");
    assert_eq!(
        versions.len(),
        1,
        "primary interval should prevent the second snapshot even when legacy alias is shorter"
    );
}
