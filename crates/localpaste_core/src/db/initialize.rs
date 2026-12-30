//! Crash-safe publication of the first database file in a directory.

use super::{
    check_for_missing_store, create_new_redb, lock::OwnerLockGuard, publication, Database,
};
use crate::db::{tables::PASTES, REDB_FILE_NAME};
use crate::AppError;
use redb::ReadableDatabase;
use std::fs::{File, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use tempfile::{PathPersistError, TempPath};

/// Completed initialization awaiting publication on a filesystem without exclusive rename.
pub(super) const PREPARED_FILE: &str = ".data.redb.initialized";

/// Initialize privately, then publish while holding directory ownership.
///
/// # Arguments
/// - `db_file`: Final path in the locked directory.
/// - `guard`: Owner lock kept across initialization and publication.
///
/// # Returns
/// The live database after publication.
///
/// # Errors
/// Returns storage, initialization and publication errors.
pub(super) fn initialize_store(
    db_file: &Path,
    guard: Arc<OwnerLockGuard>,
) -> Result<Database, AppError> {
    let staging = tempfile::Builder::new()
        .prefix(".localpaste-initialization-")
        .tempdir_in(&guard.db_dir)
        .map_err(redb::StorageError::Io)?;
    let staged = TempPath::from_path(staging.path().join(REDB_FILE_NAME));
    let database = Database::finish_open(&staged, guard.clone(), create_new_redb(&staged), false)?;
    // Windows may refuse to rename a file with an open redb handle.
    drop(database);
    sync_file(&staged)?;
    match staged.persist_noclobber(db_file) {
        Ok(()) => {}
        Err(error) if publication::needs_publication_reservation(&error.error) => {
            // Preserve the completed file if startup stops after reserving the
            // public name. The owner lock serializes this private name.
            let ready = guard.db_dir.join(PREPARED_FILE);
            error.path.persist(&ready).map_err(publish_error)?;
            sync_directory(&guard.db_dir)?;
            publish_prepared(&ready, db_file, None)?;
        }
        Err(error) => return Err(publish_error(error)),
    }
    sync_directory(&guard.db_dir)?;
    Database::open_locked(guard)
}

/// Resume publication before treating an empty first-launch reservation as corruption.
///
/// # Arguments
/// - `db_file`: Final path in the locked directory.
/// - `guard`: Owner lock held across verification and publication.
///
/// # Returns
/// True if a completed first database was published.
///
/// # Errors
/// Returns an error if the completed file cannot be verified or published.
pub(super) fn resume_if_prepared(
    db_file: &Path,
    guard: &Arc<OwnerLockGuard>,
) -> Result<bool, AppError> {
    let ready = guard.db_dir.join(PREPARED_FILE);
    match ready.symlink_metadata() {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => {
            return Err(AppError::StorageMessage(format!(
                "Expected a regular initialization file at '{}'",
                ready.display()
            )));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(redb::StorageError::Io(error).into()),
    }
    let reservation = match db_file.symlink_metadata() {
        Ok(metadata) if metadata.is_file() && metadata.len() == 0 => {
            Some(File::open(db_file).map_err(redb::StorageError::Io)?)
        }
        Ok(_) => return Ok(false),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(redb::StorageError::Io(error).into()),
    };
    // A known prior store always wins over a first-launch artifact.
    check_for_missing_store(&guard.db_dir)?;
    let db = super::open_existing_redb(&ready)?;
    db.begin_read()?.open_table(PASTES)?;
    drop(db);
    sync_file(&ready)?;
    publish_prepared(&ready, db_file, reservation)?;
    sync_directory(&guard.db_dir)?;
    Ok(true)
}

fn publish_prepared(
    ready: &Path,
    db_file: &Path,
    reservation: Option<File>,
) -> Result<(), AppError> {
    let mut ready = TempPath::from_path(ready);
    ready.disable_cleanup(true);
    match reservation {
        Some(file) => publication::publish_over_empty_reservation(ready, db_file, file),
        None => publication::publish_reserved_snapshot(ready, db_file),
    }
    .map_err(publish_error)
}

fn publish_error(error: PathPersistError) -> AppError {
    AppError::StorageMessage(format!(
        "Could not publish the initialized database: {error}"
    ))
}

fn sync_file(path: &Path) -> Result<(), AppError> {
    // The Windows flush API requires a writable handle.
    OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.sync_all())
        .map_err(redb::StorageError::Io)?;
    Ok(())
}

fn sync_directory(dir: &Path) -> Result<(), AppError> {
    #[cfg(unix)]
    File::open(dir)
        .and_then(|handle| handle.sync_all())
        .map_err(redb::StorageError::Io)?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
