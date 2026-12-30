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
pub(super) fn handle_backup_database(state: &mut WorkerState) {
    let snapshot = state.db.backup_manager().and_then(|manager| {
        BackupSnapshot::capture(&state.db.db).map(|snapshot| (manager, snapshot))
    });
    start_backup(state, move || {
        snapshot
            .and_then(|(manager, snapshot)| manager.write_snapshot(snapshot))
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
pub(super) fn handle_open_backup_location(state: &WorkerState) {
    let events = state.evt_tx.clone();
    let manager = state.db.backup_manager().map_err(|error| error.to_string());
    // Some file managers keep their launcher alive while the window is open.
    // Wait on its process away from the database worker so saves keep running.
    let launcher = thread::Builder::new()
        .name("localpaste-open-backups".into())
        .spawn(move || {
            if let Err(error) = manager.and_then(open_backup_directory) {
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

fn open_backup_directory(manager: BackupManager) -> Result<(), String> {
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
    #[cfg(windows)]
    let shell_path = explorer_path(path);
    #[cfg(windows)]
    let path = shell_path.as_ref();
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

/// Convert filesystem-form drive and UNC paths to the forms Explorer accepts.
#[cfg(windows)]
fn explorer_path(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::{
        borrow::Cow,
        ffi::OsString,
        path::{Component, PathBuf, Prefix},
    };

    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return Cow::Borrowed(path);
    };
    let prefix = match prefix.kind() {
        Prefix::VerbatimDisk(disk) => OsString::from(format!("{}:", char::from(disk))),
        Prefix::VerbatimUNC(server, share) => {
            let mut unc = OsString::from(r"\\");
            unc.push(server);
            unc.push(r"\");
            unc.push(share);
            unc
        }
        _ => return Cow::Borrowed(path),
    };
    Cow::Owned(PathBuf::from(prefix).join(components.as_path()))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn explorer_receives_standard_drive_and_unc_paths() {
        for (database_path, expected) in [
            (
                r"\\?\C:\dir with spaces\backup",
                r"C:\dir with spaces\backup",
            ),
            (r"\\?\UNC\server\share\backup", r"\\server\share\backup"),
            (r"C:\backups", r"C:\backups"),
        ] {
            assert_eq!(
                explorer_path(Path::new(database_path)).as_ref(),
                Path::new(expected)
            );
        }
    }
}
