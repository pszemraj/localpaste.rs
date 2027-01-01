//! Default checkpoints and explicitly configured snapshot intervals.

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
fn insertions_keep_older_snapshots_and_archive_the_final_overwrite() {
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
        body.push_str("The training run will resume from the most recent checkpoint after the worker retries.\n");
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
fn rapid_destructive_edits_preserve_outgoing_text_across_reopen() {
    let _env = env_lock().lock().unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().to_str().unwrap();
    let _interval = EnvGuard::remove("LOCALPASTE_VERSION_INTERVAL_SECS");
    let _legacy = EnvGuard::remove("LOCALPASTE_PASTE_VERSION_INTERVAL_SECS");
    let _limit = EnvGuard::remove("LOCALPASTE_VERSION_RETENTION_LIMIT");
    let db = with_db_init_test_lock(|| Database::new(path).unwrap());

    let words: Vec<_> = (0..=60)
        .map(|changed| {
            format!(
                "Paragraph:\n{}{}",
                "adjusted ".repeat(changed),
                "original ".repeat(60 - changed)
            )
        })
        .collect();
    let csv: Vec<_> = (0..=30)
        .rev()
        .map(|rows| {
            use std::fmt::Write;
            let mut body = String::from("id,state\n");
            for id in 0..rows {
                writeln!(body, "{id},ok").unwrap();
            }
            body
        })
        .collect();
    let urls: Vec<_> = ["alpha", "beta", "gamma"]
        .map(|name| format!("See https://{name}.example for the deployment notes."))
        .into();
    // The old character's bytes are a prefix and suffix of different
    // characters in the replacement. It is not a pure insertion.
    let unicode = vec![
        "unicode: \u{0080}".to_string(),
        "unicode: \u{0081}\u{00c0}".to_string(),
    ];

    let edits = [words, csv, urls, unicode];
    let ids: Vec<_> = edits
        .iter()
        .map(|bodies| {
            let initial = Paste::new(bodies[0].clone(), "note".into());
            db.pastes.create(&initial).unwrap();
            for body in &bodies[1..] {
                update_existing_paste(
                    &db,
                    &initial.id,
                    update_request(Some(body), None, None, None),
                    "apply a deletion or substitution",
                );
            }
            initial.id
        })
        .collect();
    drop(db);

    let db = with_db_init_test_lock(|| Database::new(path).unwrap());
    for (id, bodies) in ids.iter().zip(edits) {
        let (last, history) = bodies.split_last().unwrap();
        assert_eq!(&db.pastes.get(id).unwrap().unwrap().content, last);
        let versions = db.pastes.list_versions(id, Some(1_000)).unwrap().unwrap();
        assert_eq!(versions.len(), history.len());
        for (meta, expected) in versions.iter().zip(history.iter().rev()) {
            let snapshot = db
                .pastes
                .get_version(id, meta.version_id_ms)
                .unwrap()
                .unwrap();
            assert_eq!(&snapshot.content, expected);
        }
    }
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
