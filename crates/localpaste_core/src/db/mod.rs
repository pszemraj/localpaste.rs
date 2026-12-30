//! Database layer and transactional helpers for LocalPaste.

/// Backup utilities.
pub mod backup;
mod connection;
mod delete_undo;
/// Folder storage helpers.
pub mod folder;
mod initialize;
/// Lock handling helpers.
pub mod lock;
/// Paste storage helpers.
pub mod paste;
mod publication;
/// Typed redb table definitions.
pub mod tables;
mod time_util;
mod transactions;
mod versioning;

use crate::db::tables::{
    DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, FOLDERS,
    FOLDERS_DELETING, PASTES, PASTES_BY_UPDATED, PASTES_META, PASTES_META_STATE,
    PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META, REDB_FILE_NAME,
};
use crate::error::AppError;
use crate::folder_ops::reconcile_folder_invariants;
use connection::OpenDatabase;
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::ErrorKind;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, Weak};

pub use connection::{Connection, ReadTransaction, WriteTransaction};
pub use delete_undo::UndoTokenSelection;
pub use transactions::{FolderTxnGuard, TransactionOps};

/// Process probe state used for lock-safety decisions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessProbeResult {
    /// A matching LocalPaste process was positively identified.
    Running,
    /// No matching LocalPaste process was found.
    NotRunning,
    /// Probe tooling/parsing failed, so liveness is uncertain.
    Unknown,
}

#[cfg(unix)]
const UNIX_PGREP_EXACT_NAMES: &[&str] = &["localpaste", "localpaste-gui"];
#[cfg(unix)]
const UNIX_PGREP_CMDLINE_NAMES: &[&str] = &["generate-test-data"];

#[cfg(unix)]
fn merge_probe_result(left: ProcessProbeResult, right: ProcessProbeResult) -> ProcessProbeResult {
    use ProcessProbeResult::{NotRunning, Running, Unknown};
    match (left, right) {
        (Running, _) | (_, Running) => Running,
        (Unknown, _) | (_, Unknown) => Unknown,
        (NotRunning, NotRunning) => NotRunning,
    }
}

#[cfg(unix)]
fn pgrep_output_probe_result(stdout: &[u8], current_pid: u32) -> ProcessProbeResult {
    let mut saw_pid = false;
    let mut saw_invalid = false;

    for line in String::from_utf8_lossy(stdout).lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match trimmed.parse::<u32>() {
            Ok(pid) => {
                saw_pid = true;
                if pid != current_pid {
                    return ProcessProbeResult::Running;
                }
            }
            Err(_) => saw_invalid = true,
        }
    }

    if saw_invalid && !saw_pid {
        ProcessProbeResult::Unknown
    } else {
        ProcessProbeResult::NotRunning
    }
}

#[cfg(unix)]
fn pgrep_probe_result(args: &[&str], current_pid: u32) -> ProcessProbeResult {
    use std::process::Command;

    let output = match Command::new("pgrep").args(args).output() {
        Ok(output) => output,
        Err(err) => return pgrep_error_probe_result(&err),
    };

    if output.status.success() {
        return pgrep_output_probe_result(&output.stdout, current_pid);
    }

    if output.status.code() == Some(1) {
        ProcessProbeResult::NotRunning
    } else {
        ProcessProbeResult::Unknown
    }
}

#[cfg(unix)]
fn pgrep_error_probe_result(err: &std::io::Error) -> ProcessProbeResult {
    if err.kind() == std::io::ErrorKind::NotFound {
        tracing::warn!("pgrep is unavailable; process ownership probe is unknown");
    }
    ProcessProbeResult::Unknown
}

#[cfg(unix)]
fn pgrep_exact_name_probe_result(process_name: &str, current_pid: u32) -> ProcessProbeResult {
    pgrep_probe_result(&["-x", process_name], current_pid)
}

#[cfg(unix)]
fn pgrep_cmdline_probe_result(binary_name: &str, current_pid: u32) -> ProcessProbeResult {
    let pattern = format!(r"(^|[/ ]){}($|[[:space:]])", binary_name);
    pgrep_probe_result(&["-f", pattern.as_str()], current_pid)
}

/// Probe for other LocalPaste processes.
#[cfg(unix)]
///
/// # Returns
/// Best-effort process-liveness classification for known LocalPaste binaries.
///
/// # Errors
/// This helper does not return `Result`; probe uncertainty is represented as
/// [`ProcessProbeResult::Unknown`].
pub fn localpaste_process_probe() -> ProcessProbeResult {
    let current_pid = std::process::id();
    let exact_probe = UNIX_PGREP_EXACT_NAMES
        .iter()
        .fold(ProcessProbeResult::NotRunning, |result, name| {
            merge_probe_result(result, pgrep_exact_name_probe_result(name, current_pid))
        });
    let cmdline_probe = UNIX_PGREP_CMDLINE_NAMES
        .iter()
        .fold(ProcessProbeResult::NotRunning, |result, name| {
            merge_probe_result(result, pgrep_cmdline_probe_result(name, current_pid))
        });
    merge_probe_result(exact_probe, cmdline_probe)
}

/// Probe for other LocalPaste processes.
#[cfg(windows)]
///
/// # Returns
/// Best-effort process-liveness classification for known LocalPaste binaries.
///
/// # Errors
/// This helper does not return `Result`; probe uncertainty is represented as
/// [`ProcessProbeResult::Unknown`].
///
/// # Panics
/// This function does not intentionally panic.
pub fn localpaste_process_probe() -> ProcessProbeResult {
    use std::process::Command;

    let output = match Command::new("tasklist").arg("/FO").arg("CSV").output() {
        Ok(output) => output,
        Err(err) => return tasklist_error_probe_result(err.kind()),
    };
    if !output.status.success() {
        return ProcessProbeResult::Unknown;
    }

    let current_pid = std::process::id();
    let csv = String::from_utf8_lossy(&output.stdout);
    let mut saw_invalid = false;
    for line in csv.lines().skip(1) {
        let parts: Vec<&str> = line.trim().trim_matches('"').split("\",\"").collect();
        if parts.len() < 2 {
            saw_invalid = true;
            continue;
        }
        let process_name = parts[0].to_ascii_lowercase();
        let pid = match parts[1].parse::<u32>() {
            Ok(pid) => pid,
            Err(_) => {
                saw_invalid = true;
                continue;
            }
        };
        if (process_name == "localpaste.exe"
            || process_name == "localpaste-gui.exe"
            || process_name == "generate-test-data.exe")
            && pid != current_pid
        {
            return ProcessProbeResult::Running;
        }
    }
    if saw_invalid {
        ProcessProbeResult::Unknown
    } else {
        ProcessProbeResult::NotRunning
    }
}

#[cfg(windows)]
fn tasklist_error_probe_result(kind: std::io::ErrorKind) -> ProcessProbeResult {
    if kind == std::io::ErrorKind::NotFound {
        tracing::warn!("tasklist is unavailable; process ownership probe is unknown");
    }
    ProcessProbeResult::Unknown
}

/// Probe for other LocalPaste processes.
#[cfg(not(any(unix, windows)))]
///
/// # Returns
/// Always returns [`ProcessProbeResult::Unknown`] on unsupported platforms.
///
/// # Errors
/// This helper does not return `Result`.
pub fn localpaste_process_probe() -> ProcessProbeResult {
    ProcessProbeResult::Unknown
}

/// Database handle with access to underlying redb tables.
pub struct Database {
    pub db: Arc<Connection>,
    pub pastes: paste::PasteDb,
    pub folders: folder::FolderDb,
    owner_lock_guard: Option<Arc<lock::OwnerLockGuard>>,
    pub(crate) folder_txn_lock: Arc<Mutex<()>>,
}

#[cfg(test)]
mod tests;

/// Detect whether a DB directory appears to contain legacy sled artifacts.
///
/// # Arguments
/// - `db_dir`: Database directory path to inspect.
///
/// # Returns
/// `Ok(true)` when known sled-era marker files/directories are present.
///
/// # Errors
/// Returns an error when directory entries cannot be inspected.
pub fn looks_like_legacy_sled_layout(db_dir: &Path) -> Result<bool, AppError> {
    const SLED_HINTS: &[&str] = &[
        "blobs",
        "conf",
        "db",
        "pastes",
        "pastes_meta",
        "pastes_by_updated",
        "pastes_meta_state",
        "folders",
        "folders_deleting",
        "db.lock",
        "tree.lock",
    ];

    let entries = std::fs::read_dir(db_dir).map_err(|err| {
        AppError::StorageMessage(format!(
            "Failed to inspect database directory '{}': {}",
            db_dir.display(),
            err
        ))
    })?;

    for entry in entries {
        let entry = entry.map_err(|err| {
            AppError::StorageMessage(format!(
                "Failed to inspect database directory entry in '{}': {}",
                db_dir.display(),
                err
            ))
        })?;
        let name = entry.file_name().to_string_lossy().to_string();
        if SLED_HINTS.contains(&name.as_str()) || name.starts_with("snap.") {
            return Ok(true);
        }
    }

    Ok(false)
}

fn table_exists<K, V>(
    read_txn: &redb::ReadTransaction,
    table: redb::TableDefinition<K, V>,
) -> Result<bool, AppError>
where
    K: redb::Key + 'static,
    V: redb::Value + 'static,
{
    match read_txn.open_table(table) {
        Ok(_) => Ok(true),
        Err(redb::TableError::TableDoesNotExist(_)) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

fn meta_index_schema_current(read_txn: &redb::ReadTransaction) -> Result<bool, AppError> {
    let meta_state = match read_txn.open_table(PASTES_META_STATE) {
        Ok(table) => table,
        Err(redb::TableError::TableDoesNotExist(_)) => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    let Some(value) = meta_state.get(paste::META_SCHEMA_VERSION_KEY)? else {
        return Ok(false);
    };
    Ok(bincode::deserialize::<u64>(value.value()).ok()
        == Some(paste::CURRENT_PASTES_META_SCHEMA_VERSION))
}

fn needs_startup_schema_snapshot(db: &Connection) -> Result<bool, AppError> {
    let read_txn = db.begin_read()?;
    if !table_exists(&read_txn, PASTES)? {
        return Err(AppError::StorageMessage(
            "Existing database is missing the pastes table. Restore a verified backup to a separate directory.".into(),
        ));
    }
    let required_tables_current = table_exists(&read_txn, PASTES_META)?
        && table_exists(&read_txn, PASTES_META_STATE)?
        && table_exists(&read_txn, PASTES_BY_UPDATED)?
        && table_exists(&read_txn, PASTE_VERSIONS_META)?
        && table_exists(&read_txn, PASTE_VERSIONS_CONTENT)?
        && table_exists(&read_txn, DELETED_PASTES)?
        && table_exists(&read_txn, DELETED_PASTE_VERSIONS_META)?
        && table_exists(&read_txn, DELETED_PASTE_VERSIONS_CONTENT)?
        && table_exists(&read_txn, FOLDERS)?
        && table_exists(&read_txn, FOLDERS_DELETING)?;

    Ok(!required_tables_current || !meta_index_schema_current(&read_txn)?)
}

fn create_startup_schema_snapshot(db_file: &Path, db: &Connection) -> Result<(), AppError> {
    let backup_manager = backup::BackupManager::for_startup_repair(db_file);
    let backup_path = backup_manager.create_backup(db)?;
    if !backup_path.is_empty() {
        tracing::info!(
            "Created startup schema backup before repairing database metadata at {}",
            backup_path
        );
    }
    Ok(())
}

/// Create a new database with private file permissions on Unix.
///
/// Opening an existing or partially initialized file is handled separately.
///
/// # Returns
/// A handle to the newly initialized file.
///
/// # Errors
/// Returns an error if exclusive creation or initialization fails.
pub(super) fn create_new_redb(path: &Path) -> Result<OpenDatabase, AppError> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path).map_err(|error| {
        AppError::StorageMessage(format!(
            "Could not create database '{}': {error}",
            path.display()
        ))
    })?;
    OpenDatabase::from_file(file, true).inspect_err(|_| {
        if let Err(cleanup) = fs::remove_file(path) {
            tracing::warn!(path = %path.display(), "Could not remove incomplete database: {cleanup}");
        }
    })
}

/// Contain redb's open-time assertions on malformed file headers.
///
/// Do not decode redb's private header format here or initialize an empty file
/// when it is the only evidence that an existing store was truncated.
///
/// # Returns
/// A handle to the existing database.
///
/// # Errors
/// Returns an error if the file is missing, damaged or unavailable.
pub(crate) fn open_existing_redb(path: &Path) -> Result<OpenDatabase, AppError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(redb::StorageError::Io)?;
    #[cfg(unix)]
    if let Err(error) = restrict_database_file_permissions(&file) {
        tracing::warn!(path = %path.display(), "Could not restrict database permissions: {error}");
    }
    let db = std::panic::catch_unwind(|| OpenDatabase::from_file(file, false))
        .map_err(|_| {
            AppError::StorageMessage(format!(
                "Could not open database '{}': the file is corrupt or truncated. Keep it and restore a verified backup to a separate directory.",
                path.display()
            ))
        })??;
    Ok(db)
}

/// Remove group and world permissions from a database file created by an older version.
///
/// # Returns
/// Success once the open file grants access only to its owner.
///
/// # Errors
/// Returns an error when the permissions cannot be inspected or set.
#[cfg(unix)]
pub(crate) fn restrict_database_file_permissions(file: &fs::File) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = file.metadata()?.permissions();
    let mode = permissions.mode();
    if mode & 0o077 != 0 {
        permissions.set_mode(mode & !0o077);
        file.set_permissions(permissions)?;
    }
    Ok(())
}

/// Check for prior database state before creating or migrating into a canonical directory.
///
/// # Returns
/// Success if the directory and backup series have no evidence of an earlier store.
///
/// # Errors
/// Fails if a store appears to be missing or its directory cannot be inspected.
pub(crate) fn check_for_missing_store(db_dir: &Path) -> Result<(), AppError> {
    let missing = |path: &Path| {
        AppError::StorageMessage(format!(
            "Database '{}' is missing, but '{}' exists. Check your storage or restore a verified backup to a separate directory.",
            db_dir.join(REDB_FILE_NAME).display(), path.display()
        ))
    };
    if let Some(path) = backup::BackupManager::previous_snapshot(db_dir)? {
        return Err(missing(&path));
    }
    let entries = match db_dir.read_dir() {
        Ok(entries) => entries,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(())
        }
        Err(error) => {
            return Err(AppError::StorageMessage(format!(
                "Could not inspect database directory '{}': {error}",
                db_dir.display()
            )))
        }
    };
    for entry in entries {
        let entry = entry.map_err(|error| AppError::StorageMessage(error.to_string()))?;
        let name = entry.file_name();
        if name == crate::DB_OWNER_LOCK_FILE_NAME
            && entry
                .metadata()
                .map_err(|error| AppError::StorageMessage(error.to_string()))?
                .len()
                != 0
        {
            return Err(AppError::StorageMessage(format!(
                "Database '{}' is missing from an initialized store. Check your storage or restore a verified backup to a separate directory.",
                db_dir.join(REDB_FILE_NAME).display()
            )));
        }
        if name == "gui-state.ron"
            || name == crate::constants::API_ADDR_FILE_NAME
            || name == "data.redb.before-migration"
            || name == ".data.redb.migrating"
            || name == ".data.redb.migration-source"
            || name.to_string_lossy().starts_with("data.redb.backup.")
        {
            return Err(missing(&entry.path()));
        }
    }
    Ok(())
}

impl Database {
    fn shared_folder_txn_lock_for_db(db: &Arc<Connection>) -> Result<Arc<Mutex<()>>, AppError> {
        static REGISTRY: OnceLock<Mutex<HashMap<usize, Weak<Mutex<()>>>>> = OnceLock::new();
        let registry = REGISTRY.get_or_init(|| Mutex::new(HashMap::new()));
        let mut registry_guard = registry.lock().map_err(|_| {
            AppError::StorageMessage("Shared folder transaction lock registry poisoned".to_string())
        })?;
        registry_guard.retain(|_, lock| lock.upgrade().is_some());

        let key = Arc::as_ptr(db) as usize;
        if let Some(existing) = registry_guard.get(&key).and_then(Weak::upgrade) {
            return Ok(existing);
        }

        let shared_lock = Arc::new(Mutex::new(()));
        registry_guard.insert(key, Arc::downgrade(&shared_lock));
        Ok(shared_lock)
    }

    fn build_shared_handle(
        db: Arc<Connection>,
        owner_lock_guard: Option<Arc<lock::OwnerLockGuard>>,
        folder_txn_lock: Arc<Mutex<()>>,
    ) -> Result<Self, AppError> {
        Ok(Self {
            pastes: paste::PasteDb::new(db.clone())?,
            folders: folder::FolderDb::new(db.clone())?,
            db,
            owner_lock_guard,
            folder_txn_lock,
        })
    }

    fn run_startup_repairs(&self) -> Result<(), AppError> {
        self.folders.clear_delete_markers()?;
        if let Err(err) = reconcile_folder_invariants(self) {
            tracing::error!(
                "Startup folder invariant reconcile failed; continuing in degraded mode: {}",
                err
            );
        }
        self.pastes.ensure_meta_index_current()?;
        let discarded = TransactionOps::discard_deleted_paste_undo(self, UndoTokenSelection::All)?;
        if !discarded.is_empty() {
            tracing::info!(
                count = discarded.len(),
                "Discarded persisted delete-undo tombstones during database startup"
            );
        }
        Ok(())
    }

    fn from_shared_with_coordination(
        db: Arc<Connection>,
        owner_lock_guard: Option<Arc<lock::OwnerLockGuard>>,
        folder_txn_lock: Arc<Mutex<()>>,
    ) -> Result<Self, AppError> {
        let database = Self::build_shared_handle(db, owner_lock_guard, folder_txn_lock)?;
        database.run_startup_repairs()?;
        Ok(database)
    }

    /// Return the directory held by this store's owner lock.
    ///
    /// # Returns
    /// The canonical directory captured when opening the database, or `None`
    /// for an externally supplied connection without an owner lock.
    pub fn owned_directory(&self) -> Option<&Path> {
        self.owner_lock_guard
            .as_ref()
            .map(|guard| guard.db_dir.as_path())
    }

    /// Build a database handle from an existing shared redb instance.
    ///
    /// # Returns
    /// A [`Database`] handle that shares the same underlying redb instance.
    ///
    /// # Errors
    /// Returns an error when table accessors, coordination primitives, or
    /// startup repair passes cannot be initialized.
    pub fn from_shared(db: Arc<Connection>) -> Result<Self, AppError> {
        let folder_txn_lock = Self::shared_folder_txn_lock_for_db(&db)?;
        Self::from_shared_with_coordination(db, None, folder_txn_lock)
    }

    /// Clone this handle for another subsystem in the same process.
    ///
    /// # Returns
    /// A new [`Database`] view sharing the same storage handle, locks and versioning policy.
    ///
    /// # Errors
    /// Sharing a previously initialized handle cannot fail.
    pub fn share(&self) -> Result<Self, AppError> {
        Ok(Self {
            db: self.db.clone(),
            pastes: self.pastes.clone(),
            folders: self.folders.clone(),
            owner_lock_guard: self.owner_lock_guard.clone(),
            folder_txn_lock: self.folder_txn_lock.clone(),
        })
    }

    /// Return the effective per-paste historical snapshot retention limit.
    ///
    /// # Returns
    /// The configured retention limit captured when this database handle was
    /// opened.
    #[must_use]
    pub fn paste_version_retention_limit(&self) -> usize {
        self.pastes.version_retention_limit()
    }

    /// Open the database and initialize tables.
    ///
    /// # Returns
    /// An initialized [`Database`] instance.
    ///
    /// # Errors
    /// Returns an error when directory setup, lock acquisition, redb open, or
    /// startup invariant repair cannot be completed.
    pub fn new(path: &str) -> Result<Self, AppError> {
        Self::open_or_create(path, || Ok(())).map(|(db, _)| db)
    }

    /// Open or initialize a store after checking its selection under the owner lock.
    ///
    /// # Arguments
    /// - `path`: Selected database directory.
    /// - `validate`: Recheck any discovery conditions before modifying the file.
    ///
    /// # Returns
    /// The database and whether its file already existed when locked.
    ///
    /// # Errors
    /// Returns an error if selection, locking, opening or startup repair fails.
    pub(crate) fn open_or_create(
        path: &str,
        validate: impl FnOnce() -> Result<(), AppError>,
    ) -> Result<(Self, bool), AppError> {
        let db_dir = Path::new(path);
        if db_dir.exists() && !db_dir.is_dir() {
            return Err(AppError::StorageMessage(format!(
                "DB_PATH '{}' must be a directory",
                db_dir.display()
            )));
        }

        if db_dir.exists() {
            let db_file = db_dir.join(REDB_FILE_NAME);
            if !db_file.exists() && looks_like_legacy_sled_layout(db_dir)? {
                return Err(AppError::StorageMessage(format!(
                    "Detected legacy sled database files in '{}' but '{}' is missing.\n\
                    This build uses redb and cannot read sled data directly.\n\
                    No automatic migration is bundled in this release.\n\
                    Back up this directory, migrate it using a compatible sled->redb tool,\n\
                    or set DB_PATH to a new empty directory.",
                    db_dir.display(),
                    db_file.display()
                )));
            }
        }

        std::fs::create_dir_all(db_dir).map_err(|err| {
            AppError::StorageMessage(format!(
                "Failed to create database directory '{}': {}",
                db_dir.display(),
                err
            ))
        })?;

        let guard = Arc::new(lock::acquire_owner_lock_for_lifetime(path)?);
        validate()?;
        let db_file = guard.db_dir.join(REDB_FILE_NAME);
        if initialize::resume_if_prepared(&db_file, &guard)? {
            return Self::open_locked(guard).map(|db| (db, false));
        }
        match fs::symlink_metadata(&db_file) {
            Ok(_) => Self::open_locked(guard).map(|db| (db, true)),
            Err(error) if error.kind() == ErrorKind::NotFound => {
                check_for_missing_store(&guard.db_dir)?;
                initialize::initialize_store(&db_file, guard).map(|db| (db, false))
            }
            Err(error) => Err(AppError::StorageMessage(format!(
                "Could not inspect database '{}': {error}",
                db_file.display()
            ))),
        }
    }

    /// Open an existing store under its owner lock without creating a missing database.
    ///
    /// # Arguments
    /// - `guard`: Exclusive ownership of the store for the lifetime of the returned handle.
    ///
    /// # Returns
    /// The opened database.
    ///
    /// # Errors
    /// Returns an error if the file disappeared, redb refuses it or startup repairs fail.
    pub(crate) fn open_locked(guard: Arc<lock::OwnerLockGuard>) -> Result<Self, AppError> {
        let db_file = guard.db_dir.join(REDB_FILE_NAME);
        let database = Self::finish_open(&db_file, guard, open_existing_redb(&db_file), true)?;
        database.mark_open_published();
        Ok(database)
    }

    /// Open and repair a staged file while retaining its source as the pre-repair backup.
    ///
    /// The migration caller must keep the original file, and mark the new store
    /// initialized only after publishing the staged copy as `data.redb`.
    ///
    /// # Arguments
    /// - `db_file`: Existing database file in the locked directory.
    /// - `guard`: Exclusive directory owner lock for the returned handle.
    ///
    /// # Returns
    /// The initialized database.
    ///
    /// # Errors
    /// Returns an error if the file cannot be opened or startup repair fails.
    #[cfg(unix)]
    pub(crate) fn open_staged_migration(
        db_file: &Path,
        guard: Arc<lock::OwnerLockGuard>,
    ) -> Result<Self, AppError> {
        Self::finish_open(db_file, guard, open_existing_redb(db_file), false)
    }

    fn finish_open(
        db_file: &Path,
        guard: Arc<lock::OwnerLockGuard>,
        opened: Result<OpenDatabase, AppError>,
        needs_backup: bool,
    ) -> Result<Self, AppError> {
        let db = match opened {
            Ok(db) => Arc::new(Connection::owned(db, db_file, guard.clone())?),
            Err(AppError::Database(redb::Error::DatabaseAlreadyOpen)) => {
                match localpaste_process_probe() {
                    ProcessProbeResult::Running => {
                        return Err(AppError::StorageMessage(
                        "Another LocalPaste instance is already running.\n\
                        Please close it first, or set DB_PATH to use a different database location."
                            .to_string(),
                    ));
                    }
                    ProcessProbeResult::Unknown => {
                        return Err(AppError::StorageMessage(
                        "Database appears to be open, but LocalPaste process ownership could not be verified.\n\
                        Treat this as potentially active usage. Close localpaste/localpaste-gui/\
                        generate-test-data processes and retry, or set DB_PATH to a different location."
                            .to_string(),
                    ));
                    }
                    ProcessProbeResult::NotRunning => {
                        return Err(AppError::StorageMessage(
                            "Database appears to be open by another writer.\n\
                        Stop other LocalPaste processes or set DB_PATH to a different location."
                                .to_string(),
                        ));
                    }
                }
            }
            Err(err @ AppError::StorageMessage(_)) => return Err(err),
            Err(err) => {
                return Err(AppError::StorageMessage(format!(
                    "Could not open database '{}': {err}",
                    db_file.display()
                )));
            }
        };

        if needs_backup && needs_startup_schema_snapshot(db.as_ref())? {
            create_startup_schema_snapshot(db_file, db.as_ref()).map_err(|err| {
                AppError::StorageMessage(format!(
                    "Failed to create startup backup before database schema repair: {}",
                    err
                ))
            })?;
        }

        let folder_txn_lock = Self::shared_folder_txn_lock_for_db(&db)?;
        Self::from_shared_with_coordination(db, Some(guard), folder_txn_lock)
    }

    /// Bind recovery to the final name and record that the store is initialized.
    pub(crate) fn mark_open_published(&self) {
        self.db.use_published_path();
        let Some(guard) = self.owner_lock_guard.as_deref() else {
            return;
        };
        if let Err(error) = guard.mark_store_initialized() {
            tracing::warn!(
                path = %guard.db_dir.display(),
                "Could not record that the database was initialized: {error}"
            );
        }
    }

    /// Compatibility no-op. redb durability is guaranteed on commit.
    ///
    /// # Returns
    /// Always returns `Ok(())`.
    ///
    /// # Errors
    /// This compatibility helper currently returns no errors.
    pub fn flush(&self) -> Result<(), AppError> {
        Ok(())
    }
}

#[cfg(all(test, unix))]
mod process_detection_tests {
    use super::{
        pgrep_error_probe_result, pgrep_output_probe_result, ProcessProbeResult,
        UNIX_PGREP_CMDLINE_NAMES,
    };
    use std::io::ErrorKind;

    #[test]
    fn unix_pid_parser_matrix() {
        let current_pid = 4242u32;
        let cases = [
            (
                b"garbage\n4242\n".as_slice(),
                ProcessProbeResult::NotRunning,
            ),
            (b"1111\n4242\n".as_slice(), ProcessProbeResult::Running),
            (
                b"not-a-pid\nalso-bad\n".as_slice(),
                ProcessProbeResult::Unknown,
            ),
        ];
        for (stdout, expected) in cases {
            let probe = pgrep_output_probe_result(stdout, current_pid);
            assert_eq!(probe, expected);
        }
    }

    #[test]
    fn unix_probe_includes_tooling_writer_processes() {
        assert!(
            UNIX_PGREP_CMDLINE_NAMES.contains(&"generate-test-data"),
            "process allowlist for lock-owner detection must include tooling writers"
        );
    }

    #[test]
    fn unix_probe_error_matrix_maps_to_unknown() {
        let cases = [
            (ErrorKind::NotFound, "pgrep not found"),
            (ErrorKind::PermissionDenied, "permission denied"),
        ];
        for (kind, message) in cases {
            let err = std::io::Error::new(kind, message);
            let probe = pgrep_error_probe_result(&err);
            assert_eq!(probe, ProcessProbeResult::Unknown);
        }
    }
}

#[cfg(all(test, windows))]
mod process_detection_windows_tests {
    use super::{tasklist_error_probe_result, ProcessProbeResult};
    use std::io::ErrorKind;

    #[test]
    fn windows_probe_error_matrix_maps_to_unknown() {
        let cases = [ErrorKind::NotFound, ErrorKind::PermissionDenied];
        for kind in cases {
            let probe = tasklist_error_probe_result(kind);
            assert_eq!(probe, ProcessProbeResult::Unknown);
        }
    }
}
