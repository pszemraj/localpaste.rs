//! Integration tests for version-history API edge cases.

/// Shared real-listener server harness for version-history API tests.
pub mod support;

use axum::http::StatusCode;
use localpaste_core::env::{env_lock, EnvGuard};
use serde_json::json;
use support::{setup_test_server, test_config_for_db_path, test_server_for_config};
use tempfile::TempDir;

#[tokio::test]
// Keep the server config isolated from tests that override retention via env vars.
#[allow(clippy::await_holding_lock)]
async fn duplicate_version_accepts_an_empty_body_or_a_json_object() {
    let _env_lock = env_lock().lock().expect("env lock");
    let (server, _locks) = setup_test_server();

    let create_response = server
        .post("/api/paste")
        .json(&json!({
            "content": "v1",
            "name": "versioned"
        }))
        .await;
    assert_eq!(create_response.status_code(), StatusCode::OK);
    let created: serde_json::Value = create_response.json();
    let paste_id = created["id"].as_str().unwrap().to_string();

    let update_response = server
        .put(&format!("/api/paste/{}", paste_id))
        .json(&json!({
            "content": "v2"
        }))
        .await;
    assert_eq!(update_response.status_code(), StatusCode::OK);

    let list_versions_response = server
        .get(&format!("/api/paste/{}/versions?limit=20", paste_id))
        .await;
    assert_eq!(list_versions_response.status_code(), StatusCode::OK);
    let versions: Vec<serde_json::Value> = list_versions_response.json();
    let version_id = versions[0]["version_id_ms"].as_u64().unwrap();

    let duplicate_path = format!("/api/paste/{paste_id}/versions/{version_id}/duplicate");
    let invalid = server
        .post(&duplicate_path)
        .json(&json!({"name": 123}))
        .await;
    assert_eq!(invalid.status_code(), StatusCode::BAD_REQUEST);
    let invalid = server
        .post(&duplicate_path)
        .json(&json!(["array name"]))
        .await;
    assert_eq!(invalid.status_code(), StatusCode::BAD_REQUEST);
    let invalid = server
        .post(&duplicate_path)
        .json(&json!({"name": "é".repeat(513)}))
        .await;
    assert_eq!(invalid.status_code(), StatusCode::BAD_REQUEST);
    let rows: Vec<serde_json::Value> = server.get("/api/pastes").await.json();
    assert_eq!(rows.len(), 1, "invalid input must not create a duplicate");

    let duplicate_response = server.post(&duplicate_path).await;
    assert_eq!(duplicate_response.status_code(), StatusCode::OK);
    let duplicated: serde_json::Value = duplicate_response.json();
    assert_eq!(duplicated["content"], "v1");
    assert_ne!(duplicated["id"], created["id"]);
    assert!(
        !duplicated["name"]
            .as_str()
            .expect("duplicate name")
            .trim()
            .is_empty(),
        "bodyless duplicate should still generate a valid paste name"
    );
    let maximum_name = "é".repeat(512);
    let named = server
        .post(&duplicate_path)
        .json(&json!({"name": maximum_name}))
        .await;
    assert_eq!(named.status_code(), StatusCode::OK);
    assert_eq!(named.json::<serde_json::Value>()["name"], maximum_name);
    let empty_object = server.post(&duplicate_path).json(&json!({})).await;
    assert_eq!(empty_object.status_code(), StatusCode::OK);
}

#[tokio::test]
#[allow(clippy::await_holding_lock)]
async fn test_version_retention_cap_is_enforced_through_api_updates() {
    let _env_lock = env_lock().lock().expect("env lock");
    let _interval_guard = EnvGuard::set("LOCALPASTE_VERSION_INTERVAL_SECS", "1");
    let _retention_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "2");
    let (server, _locks) = setup_test_server();

    let create_response = server
        .post("/api/paste")
        .json(&json!({
            "content": "v1",
            "name": "retention-api"
        }))
        .await;
    assert_eq!(create_response.status_code(), StatusCode::OK);
    let created: serde_json::Value = create_response.json();
    let paste_id = created["id"].as_str().unwrap().to_string();

    let mut pruned_version_id = None;
    for content in ["v2", "v3", "v4"] {
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;
        let update_response = server
            .put(&format!("/api/paste/{}", paste_id))
            .json(&json!({ "content": content }))
            .await;
        assert_eq!(update_response.status_code(), StatusCode::OK);

        if content == "v2" {
            let versions_response = server
                .get(&format!("/api/paste/{}/versions?limit=20", paste_id))
                .await;
            assert_eq!(versions_response.status_code(), StatusCode::OK);
            let versions: Vec<serde_json::Value> = versions_response.json();
            pruned_version_id = versions[0]["version_id_ms"].as_u64();
        }
    }

    let versions_response = server
        .get(&format!("/api/paste/{}/versions?limit=20", paste_id))
        .await;
    assert_eq!(versions_response.status_code(), StatusCode::OK);
    let versions: Vec<serde_json::Value> = versions_response.json();
    assert_eq!(versions.len(), 2);

    let newest_snapshot_response = server
        .get(&format!(
            "/api/paste/{}/versions/{}",
            paste_id,
            versions[0]["version_id_ms"].as_u64().unwrap()
        ))
        .await;
    assert_eq!(newest_snapshot_response.status_code(), StatusCode::OK);
    let newest_snapshot: serde_json::Value = newest_snapshot_response.json();
    assert_eq!(newest_snapshot["content"], "v3");

    let older_snapshot_response = server
        .get(&format!(
            "/api/paste/{}/versions/{}",
            paste_id,
            versions[1]["version_id_ms"].as_u64().unwrap()
        ))
        .await;
    assert_eq!(older_snapshot_response.status_code(), StatusCode::OK);
    let older_snapshot: serde_json::Value = older_snapshot_response.json();
    assert_eq!(older_snapshot["content"], "v2");

    let pruned_response = server
        .get(&format!(
            "/api/paste/{}/versions/{}",
            paste_id,
            pruned_version_id.expect("first archived version id")
        ))
        .await;
    assert_eq!(pruned_response.status_code(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn test_version_mutations_reject_historical_snapshots_exceeding_current_size_limit() {
    let temp_dir = TempDir::new().unwrap();
    let db_path = temp_dir.path().join("version-size-limit.db");
    let paste_id: String;
    let version_id: u64;

    {
        let mut config = test_config_for_db_path(&db_path);
        config.max_paste_size = 10;
        let (server, _locks) = test_server_for_config(config);

        let create_response = server
            .post("/api/paste")
            .json(&json!({
                "content": "12345",
                "name": "seed"
            }))
            .await;
        assert_eq!(create_response.status_code(), StatusCode::OK);
        let created: serde_json::Value = create_response.json();
        paste_id = created["id"].as_str().unwrap().to_string();

        let update_response = server
            .put(&format!("/api/paste/{}", paste_id))
            .json(&json!({
                "content": "x"
            }))
            .await;
        assert_eq!(update_response.status_code(), StatusCode::OK);

        let list_versions_response = server
            .get(&format!("/api/paste/{}/versions?limit=20", paste_id))
            .await;
        assert_eq!(list_versions_response.status_code(), StatusCode::OK);
        let versions: Vec<serde_json::Value> = list_versions_response.json();
        version_id = versions[0]["version_id_ms"].as_u64().unwrap();
        server.shutdown().await;
    }

    {
        let mut config = test_config_for_db_path(&db_path);
        config.max_paste_size = 4;
        let (server, _locks) = test_server_for_config(config);

        let duplicate_response = server
            .post(&format!(
                "/api/paste/{}/versions/{}/duplicate",
                paste_id, version_id
            ))
            .await;
        assert_eq!(duplicate_response.status_code(), StatusCode::BAD_REQUEST);
        let duplicate_body: serde_json::Value = duplicate_response.json();
        assert_eq!(
            duplicate_body["error"].as_str(),
            Some("Paste size exceeds maximum of 4 bytes")
        );

        let restore = server
            .post(&format!(
                "/api/paste/{paste_id}/versions/{version_id}/restore"
            ))
            .await;
        assert_eq!(restore.status_code(), StatusCode::BAD_REQUEST);

        let reset_response = server
            .post(&format!(
                "/api/paste/{}/versions/{}/reset-hard",
                paste_id, version_id
            ))
            .await;
        assert_eq!(reset_response.status_code(), StatusCode::BAD_REQUEST);
        let reset_body: serde_json::Value = reset_response.json();
        assert_eq!(
            reset_body["error"].as_str(),
            Some("Paste size exceeds maximum of 4 bytes")
        );
        assert_eq!(
            server
                .get(&format!(
                    "/api/paste/{paste_id}/versions/{version_id}/reset-hard"
                ))
                .await
                .status_code(),
            StatusCode::BAD_REQUEST
        );

        let current_response = server.get(&format!("/api/paste/{}", paste_id)).await;
        assert_eq!(current_response.status_code(), StatusCode::OK);
        let current: serde_json::Value = current_response.json();
        assert_eq!(current["content"], "x");

        let versions_response = server
            .get(&format!("/api/paste/{}/versions?limit=20", paste_id))
            .await;
        assert_eq!(versions_response.status_code(), StatusCode::OK);
        let versions: Vec<serde_json::Value> = versions_response.json();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0]["version_id_ms"].as_u64(), Some(version_id));

        let list_response = server.get("/api/pastes?limit=20").await;
        assert_eq!(list_response.status_code(), StatusCode::OK);
        let items: Vec<serde_json::Value> = list_response.json();
        assert_eq!(
            items.len(),
            1,
            "failed duplicate must not create an oversized paste row"
        );
    }
}

#[tokio::test]
async fn restore_preserves_history_and_respects_edit_locks() {
    let (server, locks) = setup_test_server();
    let paste: serde_json::Value = server
        .post("/api/paste")
        .json(&json!({"content":"A"}))
        .await
        .json();
    let id = paste["id"].as_str().unwrap();
    let path = format!("/api/paste/{id}");
    let versions = format!("{path}/versions");
    assert_eq!(
        server
            .put(&path)
            .json(&json!({"content":"B"}))
            .await
            .status_code(),
        StatusCode::OK
    );
    let rows: Vec<serde_json::Value> = server.get(&versions).await.json();
    let target = &rows[0]["version_id_ms"];
    let restore = format!("{versions}/{target}/restore");
    let owner = localpaste_server::LockOwnerId::new("editor");
    locks.acquire(id, &owner).unwrap();
    assert_eq!(
        server.post(&restore).await.status_code(),
        StatusCode::LOCKED
    );
    locks.release(id, &owner).unwrap();
    assert_eq!(
        server
            .post(&format!("{versions}/0/restore"))
            .await
            .status_code(),
        StatusCode::NOT_FOUND
    );
    let restored: serde_json::Value = server.post(&restore).await.json();
    assert_eq!(restored["content"], "A");
    assert_eq!(restored["id"], id);
    let after: Vec<serde_json::Value> = server.get(&versions).await.json();
    assert_eq!(after.len(), 2);
    assert_eq!(after[1], rows[0]);
    let head: serde_json::Value = server
        .get(&format!("{versions}/{}", after[0]["version_id_ms"]))
        .await
        .json();
    assert_eq!(head["content"], "B");

    let preview = server.get(&format!("{versions}/{target}/reset-hard")).await;
    assert_eq!(preview.status_code(), StatusCode::OK);
    assert_eq!(
        preview.json::<serde_json::Value>(),
        json!({"snapshots_to_remove": 2})
    );
    assert_eq!(
        server
            .get(&format!("{versions}/0/reset-hard"))
            .await
            .status_code(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        server.get(&path).await.json::<serde_json::Value>(),
        restored
    );
    assert_eq!(
        server.get(&versions).await.json::<Vec<serde_json::Value>>(),
        after
    );
}
