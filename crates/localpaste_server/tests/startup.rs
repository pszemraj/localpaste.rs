//! Tests that rejected server listeners leave the database untouched.

use localpaste_server::Database;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Start the server against a disposable store with backups enabled.
fn server_command(db_dir: &Path, backup_dir: &Path, port: u16) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_localpaste"));
    for key in [
        "BIND",
        "MAX_PASTE_SIZE",
        "AUTO_SAVE_INTERVAL",
        "LOCALPASTE_SEARCH_CASE_SENSITIVE",
        "LOCALPASTE_VERSION_INTERVAL_SECS",
        "LOCALPASTE_PASTE_VERSION_INTERVAL_SECS",
        "LOCALPASTE_VERSION_RETENTION_LIMIT",
    ] {
        command.env_remove(key);
    }
    command
        .env("DB_PATH", db_dir)
        .env("PORT", port.to_string())
        .env("LP_SERVER", format!("http://127.0.0.1:{port}"))
        .env("ALLOW_PUBLIC_ACCESS", "false")
        .env("AUTO_BACKUP", "true")
        .env("LOCALPASTE_BACKUP_DIR", backup_dir)
        .env("LOCALPASTE_BACKUP_RETENTION_LIMIT", "1");
    command
}

/// Keep the server from starting if it mistakenly falls back to the configured port.
fn reserved_port() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("reserve an ephemeral port");
    let port = listener.local_addr().expect("listener address").port();
    (listener, port)
}

#[test]
fn invalid_listener_settings_leave_the_store_unopened() {
    let temp = tempfile::tempdir().expect("temporary server directory");
    let db_dir = temp.path().join("db");
    let backup_dir = temp.path().join("backups");
    let (_listener, port) = reserved_port();
    let help = server_command(&db_dir, &backup_dir, port)
        .env("BIND", "invalid")
        .arg("--help")
        .output()
        .expect("read help before validating the listener");
    assert!(help.status.success());
    let stdout = String::from_utf8(help.stdout).unwrap();
    for key in [
        "BIND",
        "ALLOW_PUBLIC_ACCESS",
        "LOCALPASTE_VERSION_INTERVAL_SECS",
        "LOCALPASTE_VERSION_RETENTION_LIMIT",
        "LOCALPASTE_BACKUP_RETENTION_LIMIT",
    ] {
        assert!(
            stdout
                .lines()
                .any(|line| line.split_whitespace().next() == Some(key)),
            "missing {key} in server help"
        );
    }
    assert!(!db_dir.exists(), "help opened the store");

    for key in ["BIND", "ALLOW_PUBLIC_ACCESS"] {
        let output = server_command(&db_dir, &backup_dir, port)
            .env(key, "invalid")
            .output()
            .expect("run server with invalid listener settings");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success() && stderr.contains(key), "{stderr}");
        assert!(!db_dir.exists(), "{key} error opened the store");
    }
}

#[cfg(unix)]
#[test]
fn strict_startup_rejects_non_unicode_listener_settings() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let temp = tempfile::tempdir().expect("temporary server directory");
    let db_dir = temp.path().join("db");
    let backup_dir = temp.path().join("backups");
    let (_listener, port) = reserved_port();
    let invalid = OsString::from_vec(vec![0xff]);
    for key in ["BIND", "ALLOW_PUBLIC_ACCESS"] {
        let output = server_command(&db_dir, &backup_dir, port)
            .env(key, &invalid)
            .output()
            .expect("run server with non-Unicode settings");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success(), "server accepted {key}");
        assert!(
            stderr.contains(&format!("{key} must be valid Unicode")),
            "{stderr}"
        );
        assert!(!db_dir.exists(), "{key} error opened the store");
    }
}

#[test]
fn occupied_listener_leaves_the_database_and_backup_series_untouched() {
    let temp = tempfile::tempdir().expect("temporary server directory");
    let db_dir = temp.path().join("db");
    let backup_dir = temp.path().join("backups");
    let db = Database::new(db_dir.to_str().expect("test path")).expect("create store");
    drop(db);
    let (_listener, port) = reserved_port();

    // Offline backup must work even with invalid listener settings and a busy port.
    let backup = server_command(&db_dir, &backup_dir, port)
        .arg("--backup")
        .env("ALLOW_PUBLIC_ACCESS", "invalid")
        .env("BIND", "invalid")
        .output()
        .expect("run offline backup");
    assert!(
        backup.status.success(),
        "{}",
        String::from_utf8_lossy(&backup.stderr)
    );
    let stdout = String::from_utf8_lossy(&backup.stdout);
    let snapshot = stdout
        .lines()
        .find_map(|line| line.strip_prefix("Database backed up to: "))
        .map(PathBuf::from)
        .expect("offline backup path");
    assert!(snapshot.starts_with(&backup_dir) && snapshot.is_file());
    let snapshot_before = fs::read(&snapshot).expect("read offline backup");
    let data_file = db_dir.join(localpaste_server::db::tables::REDB_FILE_NAME);
    let data_before = fs::read(&data_file).expect("read source database");

    let output = server_command(&db_dir, &backup_dir, port)
        .output()
        .expect("run server on a reserved port");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !output.status.success() && stderr.contains(&format!("Could not bind to 127.0.0.1:{port}")),
        "{stderr}"
    );
    let series = fs::read_dir(snapshot.parent().expect("backup series directory"))
        .expect("list backup series")
        .map(|entry| entry.expect("backup entry").path())
        .collect::<Vec<_>>();
    assert_eq!(series.as_slice(), std::slice::from_ref(&snapshot));
    assert_eq!(
        fs::read(&snapshot).expect("read preserved backup"),
        snapshot_before
    );
    assert_eq!(
        fs::read(&data_file).expect("read preserved database"),
        data_before
    );
}
