//! Database compatibility tests for version-history row shapes.

use super::*;
use crate::db::tables::{PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META};
use crate::env::{env_lock, EnvGuard};
use crate::test_support::setup_temp_db_path;
use chrono::{DateTime, Utc};
use serde::Serialize;

#[derive(Debug, Serialize)]
struct LegacyVersionMetaForTest {
    version_id_ms: u64,
    created_at: DateTime<Utc>,
    content_hash: String,
    len: usize,
}

#[test]
fn list_and_load_versions_decode_legacy_metadata_without_language_fields() {
    let _lock = env_lock().lock().expect("env lock");
    let (_temp, db_path) = setup_temp_db_path("legacy-versions");
    let db = with_db_init_test_lock(|| {
        let _interval = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "3600");
        let _retention = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "10");
        Database::new(&db_path).expect("open database")
    });
    let paste = Paste::new("current".to_string(), "legacy-version-meta".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create");

    let archived_content = "legacy snapshot";
    let version_id_ms = 0;
    let now = Utc::now();
    let empty_id_ms = now.timestamp_millis() as u64;
    let history = [
        (empty_id_ms, "", now),
        (version_id_ms, archived_content, DateTime::UNIX_EPOCH),
    ];
    let legacy_meta: Vec<_> = history
        .iter()
        .map(
            |&(version_id_ms, content, created_at)| LegacyVersionMetaForTest {
                version_id_ms,
                created_at,
                content_hash: blake3::hash(content.as_bytes()).to_hex().to_string(),
                len: content.len(),
            },
        )
        .collect();
    let encoded_meta = bincode::serialize(&legacy_meta).expect("serialize legacy metadata");
    let write_txn = db.db.begin_write().expect("begin write");
    {
        let mut versions_meta = write_txn
            .open_table(PASTE_VERSIONS_META)
            .expect("open version meta");
        let mut versions_content = write_txn
            .open_table(PASTE_VERSIONS_CONTENT)
            .expect("open version content");
        versions_meta
            .insert(paste_id.as_str(), encoded_meta.as_slice())
            .expect("insert legacy metadata");
        for (version_id_ms, content, _) in history {
            let encoded = bincode::serialize(content).expect("content");
            versions_content
                .insert((paste_id.as_str(), version_id_ms), encoded.as_slice())
                .expect("insert legacy content");
        }
    }
    write_txn.commit().expect("commit legacy metadata");

    let versions = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list legacy versions")
        .expect("paste exists");
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[0].version_id_ms, empty_id_ms);
    assert_eq!(versions[1].version_id_ms, version_id_ms);
    assert_eq!(versions[0].language, None);
    assert!(!versions[0].language_is_manual);

    let snapshot = db
        .pastes
        .get_version(&paste_id, version_id_ms)
        .expect("load legacy version")
        .expect("version exists");
    assert_eq!(snapshot.content, archived_content);
    assert_eq!(snapshot.language, None);
    assert!(!snapshot.language_is_manual);

    update_existing_paste(
        &db,
        &paste_id,
        update_request(Some("new body"), None, None, None),
        "archive current body",
    );
    let after = db
        .pastes
        .list_versions(&paste_id, Some(10))
        .expect("list after update")
        .expect("paste exists");
    assert_eq!(after.len(), 3);
    assert_eq!(after[1..], versions);
    let newest = db
        .pastes
        .get_version(&paste_id, after[0].version_id_ms)
        .expect("load latest snapshot")
        .expect("snapshot exists");
    assert_eq!(newest.content, "current");
}
