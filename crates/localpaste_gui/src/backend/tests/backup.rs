//! GUI worker backup tests.

use super::*;
use std::fs;
use std::path::Path;

#[test]
fn backend_backup_reopens_from_separate_destination_while_source_is_live() {
    let _lock = env_lock().lock().expect("env lock");
    let dir = TempDir::new().expect("temp dir");
    let db_dir = dir.path().join("live");
    let backup_root = dir.path().join("snapshots");
    let db_path = db_dir.to_str().expect("live store path");
    let _destination = EnvGuard::set(
        "LOCALPASTE_BACKUP_DIR",
        backup_root.to_str().expect("backup destination"),
    );
    let _retention = EnvGuard::remove("LOCALPASTE_BACKUP_RETENTION_LIMIT");
    let db = Database::new(db_path).expect("live store");
    let mut backend = spawn_backend(db.share().expect("share live store"), 1024);
    let paste = create_test_paste(&backend, "snapshot me");

    backend
        .cmd_tx
        .send(CoreCmd::BackupDatabase {
            db_path: db_path.into(),
        })
        .expect("queue backup");

    backend
        .cmd_tx
        .send(CoreCmd::UpdatePasteVirtual {
            id: paste.id.clone(),
            content: Rope::from_str("later edit"),
        })
        .expect("queue edit after snapshot");
    let mut backup = None;
    let mut saved = None;
    for _ in 0..2 {
        match recv_event(&backend.evt_rx) {
            CoreEvent::DatabaseBackupFinished { result } => backup = Some(result.unwrap()),
            CoreEvent::PasteSaved { paste } => saved = Some(paste),
            other => panic!("unexpected event: {other:?}"),
        }
    }
    backend
        .shutdown_and_join(true, Duration::from_secs(5))
        .unwrap();
    assert_eq!(saved.unwrap().content, "later edit");
    let backup = backup.expect("published snapshot");
    assert!(Path::new(&backup).starts_with(&backup_root));
    let reopened_dir = dir.path().join("reopened");
    fs::create_dir(&reopened_dir).expect("reopen directory");
    fs::copy(backup, reopened_dir.join("data.redb")).expect("restore copy");
    let restored = Database::new(reopened_dir.to_str().expect("restore path")).expect("read copy");
    let actual = restored
        .pastes
        .get(&paste.id)
        .expect("read row")
        .expect("row");
    assert_eq!(actual.content, paste.content);
    assert_eq!(actual.name, paste.name);
}
