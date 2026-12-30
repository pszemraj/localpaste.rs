//! GUI worker backup tests.

use super::*;
use std::fs;
use std::path::Path;

#[cfg(unix)]
#[test]
fn backup_retention_follows_the_open_store_when_a_symlink_changes() {
    use std::os::unix::fs::symlink;

    let _lock = env_lock().lock().unwrap();
    let dir = TempDir::new().unwrap();
    let live = dir.path().join("live");
    let other = dir.path().join("other");
    let alias = dir.path().join("current");
    let _destination = EnvGuard::set(
        "LOCALPASTE_BACKUP_DIR",
        dir.path().join("snapshots").to_str().unwrap(),
    );
    let _retention = EnvGuard::set("LOCALPASTE_BACKUP_RETENTION_LIMIT", "1");
    let second = Database::new(other.to_str().unwrap()).unwrap();
    let second_backup = second
        .backup_manager()
        .unwrap()
        .create_backup(&second.db)
        .unwrap();
    drop(second);

    fs::create_dir(&live).unwrap();
    symlink(&live, &alias).unwrap();
    let db = Database::new(alias.to_str().unwrap()).unwrap();
    let original = db.backup_manager().unwrap();
    let mut backend = spawn_backend(db.share().unwrap(), 1024);
    let paste = create_test_paste(&backend, "live store");
    fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    backend.cmd_tx.send(CoreCmd::BackupDatabase).unwrap();
    let CoreEvent::DatabaseBackupFinished { result } = recv_event(&backend.evt_rx) else {
        panic!("expected backup response");
    };
    backend
        .shutdown_and_join(true, Duration::from_secs(5))
        .unwrap();
    let backup = result.unwrap();
    assert!(
        Path::new(&second_backup).is_file(),
        "pruned the other store's only backup"
    );
    assert_eq!(
        db.backup_manager().unwrap().backup_dir(),
        original.backup_dir()
    );
    assert_eq!(Path::new(&backup).parent(), Some(original.backup_dir()));
    let restored = dir.path().join("restored");
    fs::create_dir(&restored).unwrap();
    fs::copy(backup, restored.join("data.redb")).unwrap();
    let copy = Database::new(restored.to_str().unwrap()).unwrap();
    assert_eq!(
        copy.pastes.get(&paste.id).unwrap().unwrap().content,
        paste.content
    );
}

#[test]
fn invalid_backup_settings_only_fail_the_backup_request() {
    let _lock = env_lock().lock().unwrap();
    let _destination = EnvGuard::remove("LOCALPASTE_BACKUP_DIR");
    let _retention = EnvGuard::set("LOCALPASTE_BACKUP_RETENTION_LIMIT", "0");
    let TestDb { _dir, db } = setup_db();
    let mut backend = spawn_backend(db, 1024);
    backend.cmd_tx.send(CoreCmd::BackupDatabase).unwrap();
    let CoreEvent::DatabaseBackupFinished { result } = recv_event(&backend.evt_rx) else {
        panic!("expected backup response");
    };
    assert!(result
        .unwrap_err()
        .contains("LOCALPASTE_BACKUP_RETENTION_LIMIT"));
    create_test_paste(&backend, "still writable");
    backend
        .shutdown_and_join(true, Duration::from_secs(5))
        .unwrap();
}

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
        .send(CoreCmd::BackupDatabase)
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
