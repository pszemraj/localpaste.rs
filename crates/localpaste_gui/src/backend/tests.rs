//! Backend worker command tests.

use super::*;
use chrono::{Duration as ChronoDuration, Utc};
use localpaste_core::db::tables::{PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META};
use localpaste_core::env::{env_lock, EnvGuard};
use localpaste_core::models::folder::Folder;
use localpaste_core::models::paste::{Paste, VersionMeta};
use localpaste_core::Database;
use ropey::Rope;
use std::thread;
use std::time::Duration;
use tempfile::TempDir;

struct TestDb {
    _dir: TempDir,
    db: Database,
}

fn setup_db() -> TestDb {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("db");
    let db = Database::new(db_path.to_str().expect("db path")).expect("db");
    TestDb { _dir: dir, db }
}

fn recv_event(rx: &crossbeam_channel::Receiver<CoreEvent>) -> CoreEvent {
    rx.recv_timeout(Duration::from_secs(2))
        .expect("expected backend event")
}

fn create_test_paste(backend: &BackendHandle, content: &str) -> Paste {
    backend
        .cmd_tx
        .send(CoreCmd::CreatePaste {
            request_id: 42,
            content: content.into(),
        })
        .expect("send create");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteCreated {
            request_id: Some(42),
            paste,
        } => {
            assert_eq!(paste.content, content);
            paste
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

fn expect_error_contains(rx: &crossbeam_channel::Receiver<CoreEvent>, expected_fragment: &str) {
    match recv_event(rx) {
        CoreEvent::Error { message, .. } => {
            assert!(
                message.contains(expected_fragment),
                "expected error containing '{}', got '{}'",
                expected_fragment,
                message
            );
        }
        other => panic!("expected error event, got {:?}", other),
    }
}

#[derive(Debug, Clone, Copy)]
enum GetPasteRouteCase {
    Selection,
    Copy,
    DiffTarget,
}

fn assert_get_paste_route(case: GetPasteRouteCase) {
    let TestDb { _dir: _guard, db } = setup_db();
    let paste = Paste::new("gamma".to_string(), "third".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create paste");

    let backend = spawn_backend(db, 10 * 1024 * 1024);
    match case {
        GetPasteRouteCase::Selection => backend
            .cmd_tx
            .send(CoreCmd::GetPaste {
                id: paste_id.clone(),
                selection_epoch: 42,
            })
            .expect("send get"),
        GetPasteRouteCase::Copy => backend
            .cmd_tx
            .send(CoreCmd::GetPasteForCopy {
                request_id: 42,
                id: paste_id.clone(),
            })
            .expect("send copy get"),
        GetPasteRouteCase::DiffTarget => backend
            .cmd_tx
            .send(CoreCmd::GetDiffTargetPaste {
                id: paste_id.clone(),
            })
            .expect("send diff target get"),
    }

    match (case, recv_event(&backend.evt_rx)) {
        (
            GetPasteRouteCase::Selection,
            CoreEvent::PasteLoaded {
                paste,
                selection_epoch: 42,
            },
        )
        | (
            GetPasteRouteCase::Copy,
            CoreEvent::PasteCopyLoaded {
                paste,
                request_id: 42,
            },
        )
        | (GetPasteRouteCase::DiffTarget, CoreEvent::DiffTargetLoaded { paste }) => {
            assert_eq!(paste.id, paste_id);
            assert_eq!(paste.content, "gamma");
        }
        (GetPasteRouteCase::Selection, other) => {
            panic!("unexpected selection event: {:?}", other)
        }
        (GetPasteRouteCase::Copy, other) => {
            panic!("unexpected copy event: {:?}", other)
        }
        (GetPasteRouteCase::DiffTarget, other) => {
            panic!("unexpected diff-target event: {:?}", other)
        }
    }

    let missing_id = "missing-id".to_string();
    match case {
        GetPasteRouteCase::Selection => backend
            .cmd_tx
            .send(CoreCmd::GetPaste {
                id: missing_id.clone(),
                selection_epoch: 42,
            })
            .expect("send missing"),
        GetPasteRouteCase::Copy => backend
            .cmd_tx
            .send(CoreCmd::GetPasteForCopy {
                request_id: 42,
                id: missing_id.clone(),
            })
            .expect("send missing copy"),
        GetPasteRouteCase::DiffTarget => backend
            .cmd_tx
            .send(CoreCmd::GetDiffTargetPaste {
                id: missing_id.clone(),
            })
            .expect("send missing diff target"),
    }

    match (case, recv_event(&backend.evt_rx)) {
        (
            GetPasteRouteCase::Selection,
            CoreEvent::PasteSelectionMissing {
                id,
                selection_epoch: 42,
            },
        )
        | (GetPasteRouteCase::Copy, CoreEvent::PasteCopyMissing { id, request_id: 42 })
        | (GetPasteRouteCase::DiffTarget, CoreEvent::DiffTargetMissing { id }) => {
            assert_eq!(id, missing_id);
        }
        (GetPasteRouteCase::Selection, other) => {
            panic!("unexpected missing-selection event: {:?}", other)
        }
        (GetPasteRouteCase::Copy, other) => {
            panic!("unexpected missing-copy event: {:?}", other)
        }
        (GetPasteRouteCase::DiffTarget, other) => {
            panic!("unexpected missing-diff-target event: {:?}", other)
        }
    }

    drop(backend);
}

#[test]
fn backend_lists_pastes() {
    let TestDb { _dir: _guard, db } = setup_db();
    let paste1 = Paste::new("alpha".to_string(), "first".to_string());
    let paste2 = Paste::new("beta".to_string(), "second".to_string());
    db.pastes.create(&paste1).expect("create paste1");
    db.pastes.create(&paste2).expect("create paste2");

    let backend = spawn_backend(db, 10 * 1024 * 1024);
    backend
        .cmd_tx
        .send(CoreCmd::ListPastes { folder_id: None })
        .expect("send list");

    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteList { items } => {
            let ids: Vec<&str> = items.iter().map(|p| p.id.as_str()).collect();
            assert!(ids.contains(&paste1.id.as_str()));
            assert!(ids.contains(&paste2.id.as_str()));
        }
        other => panic!("unexpected event: {:?}", other),
    }

    drop(backend);
}

#[test]
fn backend_list_cache_refreshes_after_external_update() {
    let TestDb { _dir: _guard, db } = setup_db();
    let external_writer = db.share().expect("share db");
    let seed = Paste::new("seed".to_string(), "seed".to_string());
    db.pastes.create(&seed).expect("create seed");

    let backend = spawn_backend(db, 10 * 1024 * 1024);
    backend
        .cmd_tx
        .send(CoreCmd::ListPastes { folder_id: None })
        .expect("send initial list");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteList { items } => assert_eq!(items.len(), 1),
        other => panic!("unexpected event: {:?}", other),
    }

    let external = Paste::new("external".to_string(), "external".to_string());
    let external_id = external.id.clone();
    external_writer
        .pastes
        .create(&external)
        .expect("create external");

    // Cache reuse should be bounded; identical list calls must eventually
    // re-read storage so API/CLI changes become visible.
    thread::sleep(Duration::from_millis(700));

    backend
        .cmd_tx
        .send(CoreCmd::ListPastes { folder_id: None })
        .expect("send refreshed list");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteList { items } => {
            assert_eq!(items.len(), 2);
            assert!(items.iter().any(|item| item.id == external_id));
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_gets_paste_and_reports_missing() {
    assert_get_paste_route(GetPasteRouteCase::Selection);
}

#[test]
fn backend_gets_picker_copy_target_without_selection_events() {
    assert_get_paste_route(GetPasteRouteCase::Copy);
}

#[test]
fn backend_gets_diff_target_and_reports_missing_without_selection_events() {
    assert_get_paste_route(GetPasteRouteCase::DiffTarget);
}

#[test]
fn backend_computes_detached_diff_preview_from_frozen_text_snapshots() {
    let TestDb { _dir: _guard, db } = setup_db();
    let backend = spawn_backend(db, 10 * 1024 * 1024);

    backend
        .cmd_tx
        .send(CoreCmd::ComputeDiffPreview {
            request_id: 7,
            left_text: "old\n".to_string(),
            right_text: "new\n".to_string(),
        })
        .expect("send detached diff preview");

    match recv_event(&backend.evt_rx) {
        CoreEvent::DiffPreviewComputed { request_id, diff } => {
            assert_eq!(request_id, 7);
            assert!(!diff.equal);
            assert_eq!(diff.unified, ["-old\n", "+new\n"]);
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_restore_refreshes_versions_with_full_history_window_limit() {
    let TestDb { _dir: _guard, db } = {
        let _env_lock = env_lock().lock().expect("env lock");
        let _retention_guard = EnvGuard::set("LOCALPASTE_VERSION_RETENTION_LIMIT", "250");
        setup_db()
    };
    assert_eq!(db.paste_version_retention_limit(), 250);
    let paste = Paste::new("v1".to_string(), "versioned".to_string());
    let paste_id = paste.id.clone();
    db.pastes.create(&paste).expect("create paste");

    let mut version_items = Vec::new();
    let write_txn = db.db.begin_write().expect("begin write");
    {
        let mut versions_meta = write_txn
            .open_table(PASTE_VERSIONS_META)
            .expect("open versions meta");
        let mut versions_content = write_txn
            .open_table(PASTE_VERSIONS_CONTENT)
            .expect("open versions content");
        for version_id_ms in 1_u64..=250 {
            version_items.push(VersionMeta {
                version_id_ms,
                created_at: Utc::now() - ChronoDuration::milliseconds((251 - version_id_ms) as i64),
                content_hash: format!("hash-{version_id_ms}"),
                len: 3,
                language: None,
                language_is_manual: false,
            });
            let encoded_content =
                bincode::serialize(&format!("v{version_id_ms}")).expect("serialize content");
            versions_content
                .insert(
                    (paste_id.as_str(), version_id_ms),
                    encoded_content.as_slice(),
                )
                .expect("insert version content");
        }
        version_items.reverse();
        let encoded_versions =
            bincode::serialize(&version_items).expect("serialize version metadata");
        versions_meta
            .insert(paste_id.as_str(), encoded_versions.as_slice())
            .expect("insert versions metadata");
    }
    write_txn.commit().expect("commit version fixtures");

    let backend = spawn_backend(db, 10 * 1024 * 1024);
    let request = |cmd| {
        backend.cmd_tx.send(cmd).unwrap();
        recv_event(&backend.evt_rx)
    };
    let version_id_ms = 999;
    for id in [paste_id.clone(), "missing".to_owned()] {
        let load = request(CoreCmd::GetPasteVersion {
            id: id.clone(),
            version_id_ms,
        });
        let copy = request(CoreCmd::DuplicatePasteVersion {
            id: id.clone(),
            version_id_ms,
            name: None,
        });
        if id == paste_id {
            assert!(matches!(load, CoreEvent::PasteVersionLoadFailed {
                paste_id: failed, version_id_ms: 999, message
            } if failed == id && message.contains("version 999 not found")));
            assert!(
                matches!(copy, CoreEvent::Error { source: CoreErrorSource::Other, message }
                if message.contains("Duplicate version failed: version 999 not found"))
            );
        } else {
            for outcome in [load, copy] {
                assert!(
                    matches!(outcome, CoreEvent::PasteMissing { id: missing } if missing == id)
                );
            }
        }
    }
    let copy = request(CoreCmd::DuplicatePasteVersion {
        id: paste_id.clone(),
        version_id_ms: 250,
        name: Some("duplicate".into()),
    });
    assert!(
        matches!(copy, CoreEvent::PasteCreated { request_id: None, paste }
        if paste.id != paste_id && paste.name == "duplicate" && paste.content == "v250")
    );

    match request(CoreCmd::RestoreVersion {
        id: paste_id.clone(),
        version_id_ms: 250,
        draft: None,
    }) {
        CoreEvent::PasteVersionRestored { paste } => assert_eq!(paste.id, paste_id),
        other => panic!("unexpected event: {:?}", other),
    }

    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteVersionsLoaded { id, items } => {
            assert_eq!(id, paste_id);
            assert_eq!(
                items.len(),
                250,
                "restore refresh should expose full retained history"
            );
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_creates_updates_and_deletes_paste() {
    let TestDb { _dir: _guard, db } = setup_db();
    let backend = spawn_backend(db, 10 * 1024 * 1024);
    let paste = create_test_paste(&backend, "fn main() {\n    println!(\"hi\");\n}");
    assert!(paste.language.is_none() && !paste.language_is_manual);
    let created_id = paste.id;
    for (content, language) in [
        (
            "fn main() { println!(\"this one-line source has more than sixty-four characters\"); }",
            Some("rust"),
        ),
        (
            "def main():\n    import sys\n    print('hello from LocalPaste', sys.version)",
            Some("python"),
        ),
        ("updated", None),
    ] {
        backend
            .cmd_tx
            .send(CoreCmd::UpdatePasteVirtual {
                id: created_id.clone(),
                content: Rope::from_str(content),
            })
            .expect("send update");
        match recv_event(&backend.evt_rx) {
            CoreEvent::PasteSaved { paste } => {
                assert_eq!(paste.id, created_id);
                assert_eq!(paste.content, content);
                assert_eq!(paste.language.as_deref(), language);
                assert!(!paste.language_is_manual);
            }
            other => panic!("unexpected event: {:?}", other),
        }
    }
    backend
        .cmd_tx
        .send(CoreCmd::DeletePaste {
            id: created_id.clone(),
        })
        .expect("send delete");
    let undo_token = match recv_event(&backend.evt_rx) {
        CoreEvent::PasteDeleted { id, undo_token } => {
            assert_eq!(id, created_id);
            let undo_token = undo_token.expect("delete should include undo token");
            assert!(!undo_token.is_empty());
            undo_token
        }
        other => panic!("unexpected event: {:?}", other),
    };

    backend
        .cmd_tx
        .send(CoreCmd::RestoreDeletedPaste {
            undo_token: undo_token.clone(),
        })
        .expect("send restore");

    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteRestored {
            paste,
            undo_token: restored_token,
        } => {
            assert_eq!(paste.id, created_id);
            assert_eq!(paste.content, "updated");
            assert_eq!(restored_token, undo_token);
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_create_uses_random_name_instead_of_content_first_line() {
    let TestDb { _dir: _guard, db } = setup_db();
    let backend = spawn_backend(db, 10 * 1024 * 1024);
    let content = "this line should not become title\nprint('hello')";

    let paste = create_test_paste(&backend, content);
    assert_ne!(paste.name, "this line should not become title");
    assert!(paste.name.contains('-'));
    assert!(!paste.name.contains(' '));
}

#[test]
fn backend_virtual_update_persists_content() {
    let TestDb { _dir: _guard, db } = setup_db();
    let backend = spawn_backend(db, 10 * 1024 * 1024);

    let created_id = create_test_paste(&backend, "hello").id;

    backend
        .cmd_tx
        .send(CoreCmd::UpdatePasteVirtual {
            id: created_id.clone(),
            content: Rope::from_str("virtual-updated"),
        })
        .expect("send virtual update");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteSaved { paste } => {
            assert_eq!(paste.id, created_id);
            assert_eq!(paste.content, "virtual-updated");
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_rejects_oversize_create_and_update() {
    let TestDb { _dir: _guard, db } = setup_db();
    let backend = spawn_backend(db, 8);

    backend
        .cmd_tx
        .send(CoreCmd::CreatePaste {
            request_id: 1,
            content: "123456789".to_string(),
        })
        .expect("send oversize create");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteCreateFailed {
            request_id,
            content,
            message,
        } => {
            assert_eq!(request_id, 1);
            assert_eq!(content, "123456789");
            assert!(message.contains("maximum of 8 bytes"));
        }
        other => panic!("unexpected event: {:?}", other),
    }

    let created_id = create_test_paste(&backend, "ok").id;

    backend
        .cmd_tx
        .send(CoreCmd::UpdatePasteVirtual {
            id: created_id.clone(),
            content: Rope::from_str("123456789"),
        })
        .expect("send oversize update");
    match recv_event(&backend.evt_rx) {
        CoreEvent::Error { source, message } => {
            assert_eq!(source, CoreErrorSource::SaveContent);
            assert!(message.contains("maximum of 8 bytes"));
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::UpdatePasteVirtual {
            id: created_id.clone(),
            content: Rope::from_str("123456789"),
        })
        .expect("send oversize virtual update");
    match recv_event(&backend.evt_rx) {
        CoreEvent::Error { source, message } => {
            assert_eq!(source, CoreErrorSource::SaveContent);
            assert!(message.contains("maximum of 8 bytes"));
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::GetPaste {
            id: created_id.clone(),
            selection_epoch: 42,
        })
        .expect("send get");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteLoaded { paste, .. } => {
            assert_eq!(paste.id, created_id);
            assert_eq!(paste.content, "ok");
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_delete_paste_updates_folder_count() {
    let TestDb { _dir: _guard, db } = setup_db();
    let backend = spawn_backend(db, 10 * 1024 * 1024);

    backend
        .cmd_tx
        .send(CoreCmd::CreateFolder {
            name: "Scripts".to_string(),
            parent_id: None,
        })
        .expect("send create folder");
    let folder_id = match recv_event(&backend.evt_rx) {
        CoreEvent::FolderSaved { folder } => folder.id,
        other => panic!("unexpected event: {:?}", other),
    };

    let paste_id = create_test_paste(&backend, "print('hello')").id;

    backend
        .cmd_tx
        .send(CoreCmd::UpdatePasteMeta {
            content: None,
            id: paste_id.clone(),
            name: None,
            language: None,
            language_is_manual: None,
            folder_id: Some(folder_id.clone()),
            tags: None,
        })
        .expect("send assign folder");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteMetaSaved { paste } => {
            assert_eq!(paste.folder_id.as_deref(), Some(folder_id.as_str()));
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::ListFolders)
        .expect("send list folders before delete");
    match recv_event(&backend.evt_rx) {
        CoreEvent::FoldersLoaded { items } => {
            let folder = items
                .iter()
                .find(|folder| folder.id == folder_id)
                .expect("folder should exist");
            assert_eq!(folder.paste_count, 1);
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::DeletePaste {
            id: paste_id.clone(),
        })
        .expect("send delete paste");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteDeleted { id, undo_token } => {
            assert_eq!(id, paste_id);
            assert!(!undo_token
                .expect("delete should include undo token")
                .is_empty());
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::ListFolders)
        .expect("send list folders after delete");
    match recv_event(&backend.evt_rx) {
        CoreEvent::FoldersLoaded { items } => {
            let folder = items
                .iter()
                .find(|folder| folder.id == folder_id)
                .expect("folder should exist");
            assert_eq!(folder.paste_count, 0);
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_searches_full_content_and_lists_folders() {
    let TestDb { _dir: _guard, db } = setup_db();
    let root = localpaste_core::models::folder::Folder::new("Root".to_string());
    db.folders.create(&root).expect("create folder");

    let paste = Paste::new("alpha beta searchable body".into(), "plain-title".into());
    db.pastes.create(&paste).expect("create paste");

    let backend = spawn_backend(db, 10 * 1024 * 1024);
    backend
        .cmd_tx
        .send(CoreCmd::SearchPastes {
            collection: crate::backend::SidebarCollection::All,
            scope: localpaste_core::models::paste::SearchScope::All,
            query: "SEARCHABLE BODY".to_string(),
            limit: 10,
            folder_id: None,
            language: None,
        })
        .expect("send search");

    match recv_event(&backend.evt_rx) {
        CoreEvent::SearchResults {
            collection: crate::backend::SidebarCollection::All,
            scope: localpaste_core::models::paste::SearchScope::All,
            query,
            items,
            ..
        } => {
            assert_eq!(query, "SEARCHABLE BODY");
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "plain-title");
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::ListFolders)
        .expect("send list folders");

    match recv_event(&backend.evt_rx) {
        CoreEvent::FoldersLoaded { items } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "Root");
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_palette_search_returns_content_matches() {
    let TestDb { _dir: _guard, db } = setup_db();
    db.pastes
        .create(&Paste::new(
            "fn main() {}".to_string(),
            "alpha-entry".to_string(),
        ))
        .expect("create alpha");
    db.pastes
        .create(&Paste::new(
            "println!(\"hello\")".to_string(),
            "beta-entry".to_string(),
        ))
        .expect("create beta");

    let backend = spawn_backend(db, 10 * 1024 * 1024);
    backend
        .cmd_tx
        .send(CoreCmd::SearchPalette {
            scope: localpaste_core::models::paste::SearchScope::All,
            query: "println!".to_string(),
            limit: 10,
        })
        .expect("send palette search");

    match recv_event(&backend.evt_rx) {
        CoreEvent::PaletteSearchResults {
            scope: localpaste_core::models::paste::SearchScope::All,
            query,
            items,
        } => {
            assert_eq!(query, "println!");
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].name, "beta-entry");
            assert!(items[0]
                .match_excerpt
                .as_deref()
                .is_some_and(|excerpt| excerpt.contains("println!")));
        }
        other => panic!("unexpected event: {:?}", other),
    }
}

#[test]
fn backend_updates_paste_metadata() {
    let TestDb { _dir: _guard, db } = setup_db();
    let backend = spawn_backend(db, 10 * 1024 * 1024);

    backend
        .cmd_tx
        .send(CoreCmd::CreateFolder {
            name: "Scripts".to_string(),
            parent_id: None,
        })
        .expect("send create folder");

    let folder_id = match recv_event(&backend.evt_rx) {
        CoreEvent::FolderSaved { folder } => folder.id,
        other => panic!("unexpected event: {:?}", other),
    };

    let paste_id = create_test_paste(&backend, "print('hi')").id;

    backend
        .cmd_tx
        .send(CoreCmd::UpdatePasteMeta {
            content: None,
            id: paste_id.clone(),
            name: Some("Script One".to_string()),
            language: Some("python".to_string()),
            language_is_manual: Some(true),
            folder_id: Some(folder_id.clone()),
            tags: Some(vec!["tooling".to_string(), "python".to_string()]),
        })
        .expect("send metadata update");

    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteMetaSaved { paste } => {
            assert_eq!(paste.id, paste_id);
            assert_eq!(paste.name, "Script One");
            assert_eq!(paste.language.as_deref(), Some("python"));
            assert!(paste.language_is_manual);
            assert_eq!(paste.folder_id.as_deref(), Some(folder_id.as_str()));
            assert_eq!(
                paste.tags,
                vec!["tooling".to_string(), "python".to_string()]
            );
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::ListFolders)
        .expect("send folder list");
    match recv_event(&backend.evt_rx) {
        CoreEvent::FoldersLoaded { items } => {
            let folder = items
                .iter()
                .find(|folder| folder.id == folder_id)
                .expect("folder should exist");
            assert_eq!(folder.paste_count, 1);
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::GetPaste {
            id: paste_id.clone(),
            selection_epoch: 42,
        })
        .expect("send get paste");
    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteLoaded { paste, .. } => {
            assert_eq!(paste.id, paste_id);
            assert_eq!(paste.language.as_deref(), Some("python"));
            assert!(paste.language_is_manual);
            assert_eq!(paste.folder_id.as_deref(), Some(folder_id.as_str()));
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::UpdatePasteMeta {
            content: None,
            id: paste_id.clone(),
            name: None,
            language: None,
            language_is_manual: Some(false),
            folder_id: Some(String::new()),
            tags: None,
        })
        .expect("send metadata clear-folder update");

    match recv_event(&backend.evt_rx) {
        CoreEvent::PasteMetaSaved { paste } => {
            assert_eq!(paste.id, paste_id);
            assert!(paste.folder_id.is_none());
            assert!(!paste.language_is_manual);
            assert!(paste.language.is_none());
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::ListFolders)
        .expect("send folder list after unfile");
    match recv_event(&backend.evt_rx) {
        CoreEvent::FoldersLoaded { items } => {
            let folder = items
                .iter()
                .find(|folder| folder.id == folder_id)
                .expect("folder should exist");
            assert_eq!(folder.paste_count, 0);
        }
        other => panic!("unexpected event: {:?}", other),
    }

    backend
        .cmd_tx
        .send(CoreCmd::UpdatePasteMeta {
            content: None,
            id: paste_id,
            name: None,
            language: None,
            language_is_manual: None,
            folder_id: Some("missing-folder".to_string()),
            tags: None,
        })
        .expect("send metadata missing-folder update");
    expect_error_contains(&backend.evt_rx, "does not exist");
}

mod backup;
mod folder;

mod search_scopes;
