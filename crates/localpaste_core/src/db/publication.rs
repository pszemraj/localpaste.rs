//! Publish initialized databases and backups when exclusive rename is unavailable.

use crate::AppError;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::path::Path;
use tempfile::{PathPersistError, TempPath};

/// Persist directory entries after a database rename or publication.
///
/// # Returns
/// Success after syncing the directory on Unix. Other platforms skip this step.
///
/// # Errors
/// Returns the directory path and I/O error if the sync fails on Unix.
pub(crate) fn sync_directory(dir: &Path) -> Result<(), AppError> {
    #[cfg(unix)]
    fs::File::open(dir)
        .and_then(|file| file.sync_all())
        .map_err(|error| {
            AppError::storage_io(format_args!("Could not sync '{}'", dir.display()), error)
        })?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}

/// Whether exclusive rename is unsupported on the destination filesystem.
///
/// # Returns
/// True when the caller may try reservation and replacement instead.
pub(super) fn needs_publication_reservation(error: &io::Error) -> bool {
    error.kind() == ErrorKind::Unsupported
        // Darwin can surface ENOTSUP directly for renamex_np(RENAME_EXCL).
        || (cfg!(target_os = "macos") && error.raw_os_error() == Some(45))
}

/// Reserve a name on filesystems such as exFAT that lack exclusive rename and hard links.
///
/// # Arguments
/// - `staged`: Completed file ready to publish.
/// - `destination`: Unoccupied name for the published file.
///
/// # Returns
/// Success when the reserved name refers to the completed file.
///
/// # Errors
/// Returns an existing destination or a failed reservation or rename.
pub(super) fn publish_reserved_snapshot(
    staged: TempPath,
    destination: &Path,
) -> Result<(), PathPersistError> {
    // create_new arbitrates between publishers. Rename replaces only our empty
    // reservation so readers never see a partially copied database.
    let reservation = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(destination)
    {
        Ok(file) => file,
        Err(error) => {
            return Err(PathPersistError {
                error,
                path: staged,
            })
        }
    };
    publish_over_empty_reservation(staged, destination, reservation)
}

/// Replace an empty reservation only while its path still identifies the same file.
///
/// # Arguments
/// - `staged`: Completed file ready to publish.
/// - `destination`: Name expected to refer to the reserved file.
/// - `reservation`: Open handle to the empty reservation.
///
/// # Returns
/// Success when the reserved name refers to the completed file.
///
/// # Errors
/// Returns an error when the reservation changed or the rename failed.
pub(super) fn publish_over_empty_reservation(
    staged: TempPath,
    destination: &Path,
    reservation: fs::File,
) -> Result<(), PathPersistError> {
    let owner = match same_file::Handle::from_file(reservation) {
        Ok(owner) => owner,
        Err(error) => {
            return Err(PathPersistError {
                error,
                path: staged,
            })
        }
    };
    let owns_empty_destination = || {
        owner
            .as_file()
            .metadata()
            .is_ok_and(|metadata| metadata.len() == 0)
            && same_file::Handle::from_path(destination).is_ok_and(|current| current == owner)
    };
    if !owns_empty_destination() {
        return Err(PathPersistError {
            error: ErrorKind::AlreadyExists.into(),
            path: staged,
        });
    }
    #[cfg(windows)]
    {
        // MoveFileEx cannot replace an open destination. Release the verified
        // reservation and let its native no-replace mode arbitrate the name
        // again, including when resuming a store prepared on another platform.
        drop(owner);
        if let Err(error) = fs::remove_file(destination) {
            return Err(PathPersistError {
                error,
                path: staged,
            });
        }
        staged.persist_noclobber(destination)
    }
    #[cfg(not(windows))]
    {
        let result = staged.persist(destination);
        if result.is_err() && owns_empty_destination() {
            if let Err(error) = fs::remove_file(destination) {
                tracing::warn!(path = %destination.display(), "Could not remove file reservation: {error}");
            }
        }
        result
    }
}
