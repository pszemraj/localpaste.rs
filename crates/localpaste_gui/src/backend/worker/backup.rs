//! Live database backup and local file manager dispatch.

use super::{send_error, CoreErrorSource, CoreEvent, WorkerState};
use localpaste_core::db::backup::{BackupManager, BackupSnapshot};
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread;

/// Capture in command order and copy on a separate thread so edits and loads can proceed.
///
/// # Arguments
/// - `state`: Worker state containing the live database and reply channel.
/// - `db_path`: Directory of the open store.
pub(super) fn handle_backup_database(state: &mut WorkerState, db_path: String) {
    let snapshot = BackupSnapshot::capture(&state.db.db);
    start_backup(state, move || {
        snapshot
            .and_then(|snapshot| BackupManager::from_env(&db_path)?.write_snapshot(snapshot))
            .map_err(|error| error.to_string())
    });
}

/// Keep one publisher per store. The GUI enables Backup again only after its reply.
///
/// # Arguments
/// - `state`: Owns the publisher handle and GUI event channel.
/// - `publish`: Writes the captured snapshot and returns its path or an error.
pub(super) fn start_backup(
    state: &mut WorkerState,
    publish: impl FnOnce() -> Result<String, String> + Send + 'static,
) {
    join_backup(state);
    let events = state.evt_tx.clone();
    let task = thread::Builder::new()
        .name("localpaste-gui-backup".into())
        .spawn(move || {
            // The one-shot job owns its read transaction and staging files.
            // Neither is reused on panic, but the GUI still needs its close guard released.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(publish))
                .unwrap_or_else(|_| Err("Database backup thread panicked".into()));
            let _ = events.send(CoreEvent::DatabaseBackupFinished { result });
        });
    match task {
        Ok(handle) => state.backup = Some(handle),
        Err(error) => {
            let _ = state.evt_tx.send(CoreEvent::DatabaseBackupFinished {
                result: Err(error.to_string()),
            });
        }
    }
}

/// Finish publication before releasing the owner lock or acknowledging shutdown.
pub(super) fn join_backup(state: &mut WorkerState) {
    if let Some(handle) = state.backup.take() {
        if handle.join().is_err() {
            tracing::warn!("Database backup thread panicked");
        }
    }
}

/// Dispatches the system file manager without blocking the database worker.
///
/// # Arguments
/// - `state`: Worker state containing the reply channel.
/// - `db_path`: Directory of the open store whose backups will be shown.
pub(super) fn handle_open_backup_location(state: &WorkerState, db_path: String) {
    let events = state.evt_tx.clone();
    // Some file managers keep their launcher alive while the window is open.
    // Wait on its process away from the database worker so saves keep running.
    let launcher = thread::Builder::new()
        .name("localpaste-open-backups".into())
        .spawn(move || {
            if let Err(error) = open_backup_directory(&db_path) {
                send_error(
                    &events,
                    CoreErrorSource::Other,
                    format!("Could not open backup location: {error}"),
                );
            }
        });
    if let Err(error) = launcher {
        send_error(
            &state.evt_tx,
            CoreErrorSource::Other,
            format!("Could not open backup location: {error}"),
        );
    }
}

fn open_backup_directory(db_path: &str) -> Result<(), String> {
    let manager = BackupManager::from_env(db_path).map_err(|error| error.to_string())?;
    let path = std::path::absolute(manager.backup_dir()).map_err(|error| error.to_string())?;
    manager
        .prepare_backup_dir()
        .map_err(|error| error.to_string())?;
    launch_file_manager(&path).map_err(|error| format!("{} ({error})", path.display()))
}

fn launch_file_manager(path: &Path) -> std::io::Result<()> {
    let launcher = match std::env::consts::OS {
        "linux" => "xdg-open",
        "macos" => "open",
        "windows" => "explorer.exe",
        _ => {
            return Err(std::io::Error::other(
                "No file manager configured for this platform",
            ))
        }
    };
    let status = Command::new(launcher)
        .arg(path)
        .stdin(Stdio::null())
        .status()?;
    // Explorer may return a nonzero exit code after passing the request to a running instance.
    if cfg!(windows) || status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "{launcher} returned {status}"
        )))
    }
}
