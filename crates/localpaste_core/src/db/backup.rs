//! Backup and restore helpers for redb databases.

use super::tables::{
    DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, FOLDERS,
    FOLDERS_DELETING, PASTES, PASTES_BY_UPDATED, PASTES_META, PASTES_META_STATE,
    PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META, REDB_FILE_NAME,
};
use super::time_util::unix_timestamp_seconds;
use super::{lock::OwnerLockGuard, Connection, Database, ReadTransaction};
use crate::error::AppError;
use redb::ReadableTable;
use std::fs::{self, OpenOptions};
use std::io::{self, ErrorKind};
use std::num::NonZeroUsize;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use tempfile::{PathPersistError, TempPath};

const BACKUP_DIR: &str = "LOCALPASTE_BACKUP_DIR";
/// Startup's bounded backup series, independent of manual backups.
pub(crate) const STARTUP_BACKUP_DIR: &str = ".localpaste-schema-backups";

fn managed_directory(source: &Path, destination: &Path) -> PathBuf {
    let location = blake3::hash(source.as_os_str().as_encoded_bytes());
    destination.join(format!("localpaste-{location}"))
}

/// A read transaction pinned at the point a backup was requested.
pub struct BackupSnapshot(ReadTransaction);

impl BackupSnapshot {
    /// Pin the committed tables before accepting subsequent writes.
    ///
    /// # Returns
    /// A snapshot that can be copied on another thread.
    ///
    /// # Errors
    /// Returns the database error if a read transaction cannot start.
    pub fn capture(db: &Connection) -> Result<Self, AppError> {
        Ok(Self(db.begin_read()?))
    }
}

/// Backup manager for a database path.
pub struct BackupManager {
    db_file_path: PathBuf,
    backup_dir: PathBuf,
    retention_limit: Option<NonZeroUsize>,
}

impl Database {
    /// Resolve backup settings for the directory locked when this database opened.
    ///
    /// # Returns
    /// A manager for the live store even if its original path was a symlink.
    ///
    /// # Errors
    /// Returns an error for invalid backup settings or a handle without an owner lock.
    pub fn backup_manager(&self) -> Result<BackupManager, AppError> {
        let guard = self.owner_lock_guard.as_deref().ok_or_else(|| {
            AppError::StorageMessage("Backups require a database owner lock".into())
        })?;
        BackupManager::from_env(guard)
    }
}

impl BackupManager {
    /// Create a backup manager for the database path.
    ///
    /// # Returns
    /// A new [`BackupManager`] bound to `db_path`.
    pub fn new(db_path: impl AsRef<Path>) -> Self {
        Self::for_source_file(&db_path.as_ref().join(REDB_FILE_NAME))
    }

    /// Create an in-place backup manager for a database file that may be staged for migration.
    ///
    /// # Returns
    /// A backup manager that writes snapshots beside `db_file`.
    ///
    /// # Panics
    /// Panics if `db_file` has no containing directory.
    pub(super) fn for_source_file(db_file: &Path) -> Self {
        Self {
            db_file_path: db_file.to_owned(),
            backup_dir: db_file
                .parent()
                .expect("database file path has a parent")
                .to_owned(),
            retention_limit: None,
        }
    }

    /// Give startup repairs their own bounded series, separate from manual backups.
    ///
    /// # Returns
    /// A manager for the two newest completed repair snapshots in this store.
    pub(super) fn for_startup_repair(db_file: &Path) -> Self {
        let mut manager = Self::for_source_file(db_file);
        manager.backup_dir = manager.backup_dir.join(STARTUP_BACKUP_DIR);
        manager.retention_limit = NonZeroUsize::new(2);
        manager
    }

    /// Read the backup destination and retention settings for an open database.
    ///
    /// With either `LOCALPASTE_BACKUP_DIR` or `LOCALPASTE_BACKUP_RETENTION_LIMIT`
    /// configured, snapshots live in a subdirectory unique to the source path.
    /// Without either setting, snapshots are written beside the database.
    ///
    /// # Arguments
    /// - `guard`: The lock identifying the source directory.
    ///
    /// # Returns
    /// A backup manager with the resolved location and retention limit.
    ///
    /// # Errors
    /// Returns an error if a setting is invalid or the destination cannot be resolved.
    pub fn from_env(guard: &OwnerLockGuard) -> Result<Self, AppError> {
        const RETENTION: &str = "LOCALPASTE_BACKUP_RETENTION_LIMIT";
        let destination = optional_env(BACKUP_DIR)?;
        let retention_limit = optional_env(RETENTION)?
            .map(|raw| {
                raw.parse::<NonZeroUsize>().map_err(|_| {
                    AppError::StorageMessage(format!("{RETENTION} must be a positive integer"))
                })
            })
            .transpose()?;
        let source = &guard.db_dir;
        let mut manager = Self::new(source);
        if destination.is_some() || retention_limit.is_some() {
            // Use the store's canonical location as its identity. Aliases share a
            // directory, while changing the store location starts a new backup series.
            let destination = destination
                .map(crate::config::expand_tilde)
                .map(PathBuf::from)
                .unwrap_or_else(|| source.clone());
            let destination = std::path::absolute(&destination).map_err(|err| {
                path_error("resolve backup destination", Path::new(&destination), err)
            })?;
            manager.backup_dir = managed_directory(source, &destination);
            manager.retention_limit = retention_limit;
        }
        Ok(manager)
    }

    /// Locate prior snapshots before reusing a canonical store path.
    ///
    /// # Returns
    /// A completed snapshot in the local or configured backup series, if present.
    ///
    /// # Errors
    /// Fails if a series exists but cannot be inspected.
    pub(super) fn previous_snapshot(source: &Path) -> Result<Option<PathBuf>, AppError> {
        let destination = optional_env(BACKUP_DIR)
            .ok()
            .flatten()
            .map(crate::config::expand_tilde)
            .map(PathBuf::from);
        let mut manager = Self::new(source);
        let directories = std::iter::once(source.join(STARTUP_BACKUP_DIR)).chain(
            std::iter::once(source)
                .chain(destination.as_deref())
                .map(|root| managed_directory(source, root)),
        );
        for directory in directories {
            manager.backup_dir = directory;
            match manager.managed_backups() {
                Ok(mut snapshots) => {
                    if let Some((_, path)) = snapshots.pop() {
                        return Ok(Some(path));
                    }
                }
                Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
                Err(e) => return Err(path_error("inspect backups in", &manager.backup_dir, e)),
            }
        }
        Ok(None)
    }

    /// Report the backup location.
    ///
    /// # Returns
    /// The directory where completed snapshots will appear.
    pub fn backup_dir(&self) -> &Path {
        &self.backup_dir
    }

    /// Create a backup by snapshotting all known tables into a new redb file.
    ///
    /// This avoids direct file-copy behavior on open databases, which can fail
    /// on platforms with strict file locking (notably Windows).
    /// Snapshot consistency comes from a source read transaction; copied rows are
    /// committed into a staged file. The final filename becomes visible once the
    /// staged database has committed and closed.
    ///
    /// # Returns
    /// The created backup file path.
    ///
    /// # Errors
    /// Returns an error when a storage operation or backup publication fails.
    pub fn create_backup(&self, db: &Connection) -> Result<String, AppError> {
        self.write_snapshot(BackupSnapshot::capture(db)?)
    }

    /// Write an already captured backup, releasing its read transaction before publication.
    ///
    /// # Returns
    /// The published path.
    ///
    /// # Errors
    /// Returns an error on storage or publication failure.
    pub fn write_snapshot(&self, snapshot: BackupSnapshot) -> Result<String, AppError> {
        if !self.db_file_path.exists() {
            return Err(AppError::StorageMessage(format!(
                "No database file exists at '{}'. Check DB_PATH before running a backup",
                self.db_file_path.display()
            )));
        }

        self.prepare_backup_dir()?;
        let staging_dir = tempfile::Builder::new()
            .prefix(".localpaste-backup-")
            .tempdir_in(&self.backup_dir)
            .map_err(|err| {
                path_error("prepare backup staging directory in", &self.backup_dir, err)
            })?;
        let staged = TempPath::from_path(staging_dir.path().join(REDB_FILE_NAME));

        let BackupSnapshot(source_read) = snapshot;
        let backup_db = super::create_new_redb(&staged)?;
        let backup_write = backup_db.begin_write()?;
        Self::copy_table(&source_read, &backup_write, PASTES)?;
        Self::copy_table(&source_read, &backup_write, PASTES_META)?;
        Self::copy_table(&source_read, &backup_write, PASTES_META_STATE)?;
        Self::copy_table(&source_read, &backup_write, PASTE_VERSIONS_META)?;
        Self::copy_table(&source_read, &backup_write, PASTE_VERSIONS_CONTENT)?;
        Self::copy_table(&source_read, &backup_write, DELETED_PASTES)?;
        Self::copy_table(&source_read, &backup_write, DELETED_PASTE_VERSIONS_META)?;
        Self::copy_table(&source_read, &backup_write, DELETED_PASTE_VERSIONS_CONTENT)?;
        Self::copy_table(&source_read, &backup_write, FOLDERS)?;
        Self::copy_table(&source_read, &backup_write, FOLDERS_DELETING)?;
        Self::copy_table(&source_read, &backup_write, PASTES_BY_UPDATED)?;
        backup_write.commit()?;
        drop(backup_db);
        drop(source_read);

        let backup_path =
            self.publish_backup(staged, unix_timestamp_seconds(SystemTime::now())?)?;
        if let Some(limit) = self.retention_limit {
            if let Err(err) = self.prune_backups(limit.get(), &backup_path) {
                tracing::warn!(path = %self.backup_dir.display(), "Could not apply backup retention: {err}");
            }
        }
        tracing::info!("Created database backup at: {:?}", backup_path);
        Ok(backup_path.to_string_lossy().to_string())
    }

    /// Ensure that the backup directory exists before publishing or opening it.
    ///
    /// # Returns
    /// `Ok(())` when the directory is ready.
    ///
    /// # Errors
    /// Returns an error on a directory access failure or if a directory with
    /// retention enabled resolves through a symlink in its final component.
    pub fn prepare_backup_dir(&self) -> Result<(), AppError> {
        fs::create_dir_all(&self.backup_dir)
            .map_err(|err| path_error("create backup directory", &self.backup_dir, err))?;
        // A managed directory should never redirect retention to another store.
        if self.retention_limit.is_some()
            && fs::symlink_metadata(&self.backup_dir)
                .map_err(|err| path_error("inspect backup directory", &self.backup_dir, err))?
                .is_symlink()
        {
            return Err(AppError::StorageMessage(format!(
                "Backup retention requires a real directory at {}",
                self.backup_dir.display()
            )));
        }
        Ok(())
    }

    fn publish_backup(
        &self,
        mut staged: TempPath,
        mut timestamp: u64,
    ) -> Result<PathBuf, AppError> {
        let mut suffix = 0;
        if self.retention_limit.is_some() {
            // Pruning may have freed an earlier suffix. Continue the sequence
            // so that filename order still follows publication order.
            if let Some(((previous_timestamp, previous_suffix), _)) = self
                .managed_backups()
                .map_err(|err| path_error("list managed backups in", &self.backup_dir, err))?
                .into_iter()
                .max_by_key(|(order, _)| *order)
            {
                if previous_timestamp >= timestamp {
                    timestamp = previous_timestamp;
                    suffix = next_backup_suffix(previous_suffix)?;
                }
            }
        }
        let stem = format!("{REDB_FILE_NAME}.backup.{timestamp}");
        loop {
            let backup_path = self.backup_dir.join(if suffix == 0 {
                format!("{stem}.redb")
            } else {
                format!("{stem}.{suffix}.redb")
            });
            match publish_snapshot_file(staged, &backup_path, |source, destination| {
                source.persist_noclobber(destination)
            }) {
                Ok(()) => return Ok(backup_path),
                Err(err) if err.error.kind() == ErrorKind::AlreadyExists => {
                    staged = err.path;
                    suffix = next_backup_suffix(suffix)?;
                }
                Err(err) => {
                    return Err(path_error("publish backup at", &backup_path, err.error));
                }
            }
        }
    }

    fn managed_backups(&self) -> io::Result<Vec<((u64, u64), PathBuf)>> {
        let mut backups = Vec::new();
        for entry in fs::read_dir(&self.backup_dir)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(order) = name.to_str().and_then(backup_order) {
                // An interrupted fallback publication may leave an empty reservation.
                let metadata = entry.metadata()?;
                if metadata.is_file() && metadata.len() != 0 {
                    backups.push((order, entry.path()));
                }
            }
        }
        Ok(backups)
    }

    fn prune_backups(&self, limit: usize, new_backup: &Path) -> io::Result<()> {
        let mut backups = self.managed_backups()?;
        backups.sort_unstable_by_key(|(order, _)| std::cmp::Reverse(*order));
        for (_, path) in backups.into_iter().skip(limit) {
            // A concurrent publisher may have created newer snapshots.
            if path != new_backup {
                match fs::remove_file(path) {
                    Ok(()) => {}
                    Err(err) if err.kind() == ErrorKind::NotFound => {}
                    Err(err) => return Err(err),
                }
            }
        }
        Ok(())
    }

    fn copy_table<K: redb::Key + 'static, V: redb::Value + 'static>(
        source: &redb::ReadTransaction,
        destination: &redb::WriteTransaction,
        table: redb::TableDefinition<K, V>,
    ) -> Result<(), AppError> {
        let source_table = match source.open_table(table) {
            Ok(source_table) => source_table,
            Err(redb::TableError::TableDoesNotExist(_)) => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        let mut destination_table = destination.open_table(table)?;
        for row in source_table.iter()? {
            let (key, value) = row?;
            destination_table.insert(key.value(), value.value())?;
        }
        Ok(())
    }
}

/// Publish a staged file without replacing an existing snapshot.
fn publish_snapshot_file(
    staged: TempPath,
    destination: &Path,
    publish_direct: impl FnOnce(TempPath, &Path) -> Result<(), PathPersistError>,
) -> Result<(), PathPersistError> {
    match publish_direct(staged, destination) {
        Err(PathPersistError { error, path }) if needs_publication_reservation(&error) => {
            publish_reserved_snapshot(path, destination)
        }
        result => result,
    }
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
    let result = staged.persist(destination);
    if result.is_err() && owns_empty_destination() {
        if let Err(error) = fs::remove_file(destination) {
            tracing::warn!(path = %destination.display(), "Could not remove backup reservation: {error}");
        }
    }
    result
}

fn next_backup_suffix(suffix: u64) -> Result<u64, AppError> {
    suffix
        .checked_add(1)
        .ok_or_else(|| AppError::StorageMessage("Backup filename suffix exhausted".to_owned()))
}

fn optional_env(name: &str) -> Result<Option<String>, AppError> {
    match std::env::var(name) {
        Ok(value) if !value.trim().is_empty() => Ok(Some(value.trim().to_owned())),
        Err(std::env::VarError::NotPresent) => Ok(None),
        _ => Err(AppError::StorageMessage(format!(
            "{name} must be nonempty text"
        ))),
    }
}

fn backup_order(file_name: &str) -> Option<(u64, u64)> {
    let key = file_name
        .strip_prefix(REDB_FILE_NAME)?
        .strip_prefix(".backup.")?
        .strip_suffix(".redb")?;
    let (timestamp_raw, suffix_raw) = key.split_once('.').unwrap_or((key, "0"));
    let timestamp: u64 = timestamp_raw.parse().ok()?;
    let suffix: u64 = suffix_raw.parse().ok()?;
    (timestamp.to_string() == timestamp_raw
        && suffix.to_string() == suffix_raw
        && (suffix != 0 || timestamp_raw == key))
        .then_some((timestamp, suffix))
}

fn path_error(action: &str, path: &Path, err: io::Error) -> AppError {
    AppError::StorageMessage(format!("Failed to {action} {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::{unix_timestamp_seconds, BackupManager, Connection, REDB_FILE_NAME};
    use crate::db::lock::acquire_owner_lock_for_lifetime;
    use crate::db::paste::{CURRENT_PASTES_META_SCHEMA_VERSION, META_SCHEMA_VERSION_KEY};
    use crate::db::tables::{
        DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, PASTES,
        PASTES_META, PASTES_META_STATE,
    };
    use crate::db::TransactionOps;
    use crate::env::{env_lock, EnvGuard};
    use crate::error::AppError;
    use crate::models::folder::Folder;
    use crate::models::paste::{Paste, UpdatePasteRequest};
    use crate::test_support::open_test_database;
    use redb::{ReadableDatabase, TableDefinition};
    use std::sync::Barrier;
    use std::time::{Duration, UNIX_EPOCH};
    use std::{fs, thread};
    use tempfile::{TempDir, TempPath};

    #[test]
    fn backup_timestamp_reports_error_for_pre_epoch_clock() {
        let pre_epoch = UNIX_EPOCH - Duration::from_secs(1);
        let err = unix_timestamp_seconds(pre_epoch).expect_err("pre-epoch time should fail");
        match err {
            AppError::StorageMessage(message) => {
                assert!(
                    message.contains("Failed to compute backup timestamp"),
                    "unexpected error: {}",
                    message
                );
            }
            other => panic!("unexpected error variant: {:?}", other),
        }
    }

    #[test]
    fn publishing_concurrent_backups_preserves_existing_files() {
        let dir = TempDir::new().expect("temp dir");
        let manager = BackupManager::new(dir.path().to_str().expect("db path"));
        let existing = dir.path().join("data.redb.backup.123.redb");
        fs::write(&existing, "existing backup").expect("seed existing backup");
        let staged = ["first", "second"].map(|body| {
            let path = dir.path().join(body);
            fs::write(&path, body).expect("stage backup");
            (TempPath::from_path(path), body)
        });

        let barrier = Barrier::new(2);
        let mut paths = thread::scope(|scope| {
            staged
                .map(|(staged, body)| {
                    let manager = &manager;
                    let barrier = &barrier;
                    scope.spawn(move || {
                        barrier.wait();
                        let path = manager.publish_backup(staged, 123).expect("publish backup");
                        assert_eq!(fs::read_to_string(&path).expect("read backup"), body);
                        path
                    })
                })
                .map(|worker| worker.join().expect("backup worker"))
        });

        paths.sort();
        assert_eq!(
            paths,
            [
                dir.path().join("data.redb.backup.123.1.redb"),
                dir.path().join("data.redb.backup.123.2.redb"),
            ]
        );
        assert_eq!(
            fs::read_to_string(existing).expect("existing backup"),
            "existing backup"
        );
    }

    #[test]
    fn unsupported_exclusive_rename_uses_only_an_unoccupied_backup_path() {
        let dir = TempDir::new().unwrap();
        let manager = BackupManager::new(dir.path());
        let name = "data.redb.backup.123.redb";
        let destination = dir.path().join(name);
        let stale_reservation = dir.path().join("data.redb.backup.124.redb");
        fs::write(&destination, b"existing backup").unwrap();
        fs::write(&stale_reservation, b"").unwrap();
        let staged = dir.path().join("staged");
        let db = crate::db::create_new_redb(&staged).unwrap();
        let txn = db.begin_write().unwrap();
        txn.open_table(PASTES)
            .unwrap()
            .insert("kept", &b"snapshot body"[..])
            .unwrap();
        txn.commit().unwrap();
        drop(db);

        let no_exclusive_rename = |path, _: &std::path::Path| {
            Err(tempfile::PathPersistError {
                error: if cfg!(target_os = "macos") {
                    std::io::Error::from_raw_os_error(45)
                } else {
                    std::io::ErrorKind::Unsupported.into()
                },
                path,
            })
        };
        let collision = super::publish_snapshot_file(
            TempPath::from_path(&staged),
            &destination,
            no_exclusive_rename,
        )
        .unwrap_err();
        assert_eq!(collision.error.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read(&destination).unwrap(), b"existing backup");
        let next = dir.path().join("data.redb.backup.123.1.redb");
        super::publish_snapshot_file(collision.path, &next, no_exclusive_rename).unwrap();

        let reopened = redb::Database::open(&next).unwrap();
        let txn = reopened.begin_read().unwrap();
        assert_eq!(
            txn.open_table(PASTES)
                .unwrap()
                .get("kept")
                .unwrap()
                .unwrap()
                .value(),
            b"snapshot body"
        );
        assert_eq!(manager.managed_backups().unwrap().len(), 2);
        manager.prune_backups(1, &next).unwrap();
        assert!(!destination.exists());
        assert!(stale_reservation.exists());

        // An ordinary rename failure must return the unused name to the directory.
        let missing = TempPath::from_path(dir.path().join("missing"));
        assert!(super::publish_snapshot_file(missing, &destination, no_exclusive_rename).is_err());
        assert!(!destination.exists());
    }

    #[test]
    fn copy_failure_leaves_no_backup_or_staging_directory() {
        let dir = TempDir::new().expect("temp dir");
        let source_path = dir.path().join(REDB_FILE_NAME);
        let source = Connection::unmanaged(
            redb::Database::create(&source_path).expect("create source database"),
        );
        let write = source.begin_write().expect("source write");
        write
            .open_table(PASTES)
            .expect("open compatible table")
            .insert("first", b"copied".as_slice())
            .expect("seed a row to copy before the error");
        write
            .open_table(TableDefinition::<&str, u64>::new("pastes_meta"))
            .expect("create incompatible table");
        write.commit().expect("commit source");

        let manager = BackupManager::new(dir.path().to_str().expect("db path"));
        let error = manager
            .create_backup(&source)
            .expect_err("copy should fail");
        assert!(matches!(
            error,
            AppError::Database(redb::Error::TableTypeMismatch { .. })
        ));
        let remaining: Vec<_> = dir
            .path()
            .read_dir()
            .expect("read DB directory")
            .map(|entry| entry.expect("DB directory entry").path())
            .collect();
        assert_eq!(remaining, [source_path]);
    }

    #[test]
    fn retention_keeps_the_newest_backup_for_each_store() {
        let _lock = env_lock().lock().expect("env lock");
        let dir = TempDir::new().expect("temp dir");
        let destination = dir.path().join("backups");
        let _destination = EnvGuard::set(
            "LOCALPASTE_BACKUP_DIR",
            destination.to_str().expect("backup directory"),
        );
        let _retention = EnvGuard::set("LOCALPASTE_BACKUP_RETENTION_LIMIT", "1");
        let open = |name: &str| {
            let db_path = dir.path().join(name);
            fs::create_dir(&db_path).expect("create DB directory");
            let db = Connection::unmanaged(
                redb::Database::create(db_path.join(REDB_FILE_NAME)).expect("create DB"),
            );
            let guard = acquire_owner_lock_for_lifetime(db_path.to_str().unwrap()).unwrap();
            let manager = BackupManager::from_env(&guard).expect("backup manager");
            assert_eq!(manager.backup_dir().parent(), Some(destination.as_path()));
            assert!(!manager.backup_dir().exists());
            (db, manager)
        };
        let (db, manager) = open("first");
        let (other_db, other) = open("second");
        let other_backup = other.create_backup(&other_db).expect("other backup");
        let first = manager.create_backup(&db).expect("first backup");
        let unrelated = manager.backup_dir().join("data.redb.backup.current.redb");
        fs::write(&unrelated, "keep").expect("write unrelated file");
        let directory = manager.backup_dir().join("data.redb.backup.123.redb");
        fs::create_dir(&directory).expect("create unrelated directory");
        #[cfg(unix)]
        let symlink = {
            let path = manager.backup_dir().join("data.redb.backup.124.redb");
            std::os::unix::fs::symlink(&other_backup, &path).expect("create unrelated symlink");
            path
        };
        let newest = manager.create_backup(&db).expect("newest backup");
        assert_ne!(first, newest);
        assert!(!std::path::Path::new(&first).exists());
        assert!(redb::Database::open(&newest).is_ok());
        assert!(redb::Database::open(&other_backup).is_ok());
        assert!(unrelated.is_file());
        assert!(directory.is_dir());
        #[cfg(unix)]
        assert!(symlink.is_symlink());
    }

    #[test]
    fn pruning_and_clock_changes_preserve_backup_order() {
        let dir = TempDir::new().expect("temp dir");
        let mut manager = BackupManager::new(dir.path().to_str().expect("DB path"));
        manager.retention_limit = std::num::NonZeroUsize::new(1);
        let mut names = Vec::new();
        for timestamp in [123, 123, 122] {
            let staged = dir.path().join("staged");
            fs::write(&staged, "backup").expect("stage backup");
            let path = manager
                .publish_backup(TempPath::from_path(staged), timestamp)
                .expect("publish");
            manager.prune_backups(1, &path).expect("prune");
            assert_eq!(fs::read_dir(dir.path()).expect("list files").count(), 1);
            names.push(path.file_name().expect("backup name").to_owned());
        }
        assert_eq!(
            names,
            [
                "data.redb.backup.123.redb",
                "data.redb.backup.123.1.redb",
                "data.redb.backup.123.2.redb",
            ]
        );
    }

    #[test]
    fn backup_config_defaults_and_rejects_malformed_options() {
        let _lock = env_lock().lock().expect("env lock");
        let _dir = EnvGuard::remove("LOCALPASTE_BACKUP_DIR");
        let _limit = EnvGuard::remove("LOCALPASTE_BACKUP_RETENTION_LIMIT");
        let temp = TempDir::new().expect("temp dir");
        let source = acquire_owner_lock_for_lifetime(temp.path().to_str().unwrap()).unwrap();
        let defaults = BackupManager::from_env(&source).expect("backup config");
        let canonical = temp.path().canonicalize().unwrap();
        assert_eq!(defaults.backup_dir(), canonical);
        assert_eq!(defaults.retention_limit, None);
        for invalid in ["", "0", "-1", "many"] {
            let _invalid = EnvGuard::set("LOCALPASTE_BACKUP_RETENTION_LIMIT", invalid);
            assert!(BackupManager::from_env(&source).is_err());
        }
        {
            let _invalid = EnvGuard::set("LOCALPASTE_BACKUP_DIR", " ");
            assert!(BackupManager::from_env(&source).is_err());
        }
        let _configured = EnvGuard::set("LOCALPASTE_BACKUP_RETENTION_LIMIT", "2");
        let retention = BackupManager::from_env(&source).expect("retention config");
        assert_eq!(retention.backup_dir().parent(), Some(canonical.as_path()));
        assert_eq!(
            retention.retention_limit.map(std::num::NonZeroUsize::get),
            Some(2)
        );
    }

    #[test]
    fn create_backup_writes_snapshot_file_for_open_database() {
        let temp_dir = TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db_path_str = db_path.to_str().expect("db path");

        let db = open_test_database(db_path_str);
        let folder = Folder::new("backup-folder".to_string());
        db.folders.create(&folder).expect("create folder");
        let paste = Paste::new("backup-body".to_string(), "backup-name".to_string());
        TransactionOps::create_paste_with_folder(&db, &paste, &folder.id)
            .expect("create paste in folder");
        db.pastes
            .update(
                paste.id.as_str(),
                UpdatePasteRequest {
                    content: Some("backup-body-updated".to_string()),
                    name: None,
                    language: None,
                    language_is_manual: None,
                    folder_id: None,
                    tags: None,
                },
                None,
            )
            .expect("update paste");
        let version_id = db
            .pastes
            .list_versions(paste.id.as_str(), Some(1))
            .expect("list versions")
            .expect("paste should exist")
            .first()
            .expect("stored version")
            .version_id_ms;
        let deleted = Paste::new("deleted-body".to_string(), "deleted-name".to_string());
        db.pastes.create(&deleted).expect("create deleted paste");
        db.pastes
            .update(
                deleted.id.as_str(),
                UpdatePasteRequest {
                    content: Some("deleted-body-updated".to_string()),
                    name: None,
                    language: None,
                    language_is_manual: None,
                    folder_id: None,
                    tags: None,
                },
                None,
            )
            .expect("update deleted paste");
        let deleted_version_id = db
            .pastes
            .list_versions(deleted.id.as_str(), Some(1))
            .expect("list deleted versions")
            .expect("deleted paste should exist")
            .first()
            .expect("stored deleted version")
            .version_id_ms;
        let deleted_token = "backup-delete-undo";
        assert!(
            TransactionOps::delete_paste_with_folder_staged_undo(
                &db,
                deleted.id.as_str(),
                deleted_token,
                i64::MAX,
            )
            .expect("stage deleted paste"),
            "deleted paste should be staged"
        );

        let manager = BackupManager::new(db_path_str);
        let backup_path = manager
            .create_backup(db.db.as_ref())
            .expect("create backup path");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for file in [
                db_path.join(REDB_FILE_NAME),
                std::path::PathBuf::from(&backup_path),
            ] {
                assert_eq!(fs::metadata(file).unwrap().permissions().mode() & 0o077, 0);
            }
        }
        let restore_path = temp_dir.path().join("restored");
        fs::create_dir(&restore_path).expect("create restore directory");
        fs::copy(&backup_path, restore_path.join(REDB_FILE_NAME)).expect("copy backup");
        let restored = open_test_database(restore_path.to_str().expect("restore path"));
        let restored_paste = restored
            .pastes
            .get(&paste.id)
            .expect("read restored paste")
            .expect("restored paste");
        assert_eq!(restored_paste.name, paste.name);
        assert_eq!(restored_paste.content, "backup-body-updated");
        assert_eq!(
            restored_paste.folder_id.as_deref(),
            Some(folder.id.as_str())
        );
        let snapshot = restored
            .pastes
            .get_version(&paste.id, version_id)
            .expect("read restored history")
            .expect("restored version");
        assert_eq!(snapshot.content, "backup-body");
        let restored_folder = restored
            .folders
            .get(&folder.id)
            .expect("read restored folder")
            .expect("restored folder");
        assert_eq!(restored_folder.name, folder.name);
        assert_eq!(restored_folder.paste_count, 1);

        let backup = redb::Database::open(&backup_path).expect("open published backup");
        let read_txn = backup.begin_read().expect("begin read");
        let metas = read_txn.open_table(PASTES_META).expect("open metas");
        let meta_state = read_txn
            .open_table(PASTES_META_STATE)
            .expect("open meta state");
        let deleted_pastes = read_txn
            .open_table(DELETED_PASTES)
            .expect("open deleted pastes");
        let deleted_versions_meta = read_txn
            .open_table(DELETED_PASTE_VERSIONS_META)
            .expect("open deleted versions meta");
        let deleted_versions_content = read_txn
            .open_table(DELETED_PASTE_VERSIONS_CONTENT)
            .expect("open deleted versions content");
        assert!(
            metas.get(paste.id.as_str()).expect("meta lookup").is_some(),
            "backup must include metadata rows"
        );
        let schema_version = meta_state
            .get(META_SCHEMA_VERSION_KEY)
            .expect("meta state lookup")
            .expect("meta state row");
        let schema_version: u64 =
            bincode::deserialize(schema_version.value()).expect("decode schema version");
        assert_eq!(schema_version, CURRENT_PASTES_META_SCHEMA_VERSION);
        assert!(
            deleted_pastes
                .get(deleted_token)
                .expect("deleted paste lookup")
                .is_some(),
            "backup must include staged deleted paste rows"
        );
        assert!(
            deleted_versions_meta
                .get(deleted_token)
                .expect("deleted version meta lookup")
                .is_some(),
            "backup must include staged deleted version metadata"
        );
        assert!(
            deleted_versions_content
                .get((deleted_token, deleted_version_id))
                .expect("deleted version content lookup")
                .is_some(),
            "backup must include staged deleted version content"
        );
    }
}
