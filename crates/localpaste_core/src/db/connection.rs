//! Reopen a file-backed redb database after a failed I/O operation.

use super::{lock::OwnerLockGuard, REDB_FILE_NAME};
use crate::AppError;
use redb::{
    backends::FileBackend, Database, ReadableDatabase, StorageBackend, StorageError,
    TransactionError,
};
use std::{
    fs::File,
    io,
    ops::Deref,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, MutexGuard, OnceLock,
    },
};

/// Share one redb connection and its recovery state across database accessors.
pub struct Connection {
    inner: Mutex<Option<Arc<OpenDatabase>>>,
    recovery: Option<Arc<Recovery>>,
    write_gate: Mutex<()>,
}

/// Drop redb before releasing its writer lock, even if a transaction outlives its accessor.
pub(crate) struct OpenDatabase {
    inner: Database,
    failed: Arc<AtomicBool>,
    identity: Option<same_file::Handle>,
    recovery: Option<Arc<Recovery>>,
}

impl Deref for OpenDatabase {
    type Target = Database;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// redb can satisfy begin_read from cache after an I/O error, then fail on
/// every uncached row. Observe the actual backend error before the next request.
#[derive(Debug)]
struct TrackedBackend<B> {
    inner: B,
    failed: Arc<AtomicBool>,
    create: bool,
}

impl<B> TrackedBackend<B> {
    fn track<T>(&self, result: io::Result<T>) -> io::Result<T> {
        result.inspect_err(|_| self.failed.store(true, Ordering::Release))
    }
}

impl<B: StorageBackend> StorageBackend for TrackedBackend<B> {
    fn len(&self) -> io::Result<u64> {
        // create_with_backend can initialize an empty file. Only a freshly
        // created file is eligible, never a truncated existing store.
        self.track(match self.inner.len() {
            Ok(0) if !self.create => Err(io::ErrorKind::InvalidData.into()),
            result => result,
        })
    }

    fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        self.track(self.inner.read(offset, out))
    }

    fn set_len(&self, len: u64) -> io::Result<()> {
        self.track(self.inner.set_len(len))
    }

    fn sync_data(&self) -> io::Result<()> {
        self.track(self.inner.sync_data())
    }

    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        self.track(self.inner.write(offset, data))
    }

    fn close(&self) -> io::Result<()> {
        self.inner.close()
    }
}

impl OpenDatabase {
    /// Open redb on its normal locking file backend and observe I/O failures.
    ///
    /// # Arguments
    /// - `file`: Read-write handle to the database file.
    /// - `create`: Allow initialization only when this caller created the file exclusively.
    ///
    /// # Returns
    /// The open database, with initialization allowed only for a new file.
    ///
    /// # Errors
    /// Returns file locking or database initialization errors.
    pub(super) fn from_file(file: File, create: bool) -> Result<Self, AppError> {
        // Pin the descriptor handed to redb, even if a rename races startup.
        let identity = file
            .try_clone()
            .and_then(same_file::Handle::from_file)
            .map_err(StorageError::Io)?;
        Self::from_backend(
            &Database::builder(),
            FileBackend::new(file)?,
            identity,
            create,
        )
    }

    fn from_backend(
        builder: &redb::Builder,
        inner: impl StorageBackend,
        identity: same_file::Handle,
        create: bool,
    ) -> Result<Self, AppError> {
        let failed = Arc::new(AtomicBool::new(false));
        let inner = builder.create_with_backend(TrackedBackend {
            inner,
            failed: Arc::clone(&failed),
            create,
        })?;
        Ok(Self {
            inner,
            failed,
            identity: Some(identity),
            recovery: None,
        })
    }
}

/// Preserve ownership and file identity while replacing redb's failed handle.
struct Recovery {
    owner: Arc<OwnerLockGuard>,
    identity: same_file::Handle,
    opening_path: PathBuf,
    published: OnceLock<PathBuf>,
}

impl Recovery {
    /// Refuse commits through an unlinked descriptor or into a different store.
    fn checked_path(&self) -> io::Result<&Path> {
        let path = self.published.get().unwrap_or(&self.opening_path);
        self.verify_file(path)?;
        Ok(path)
    }

    /// Both commits and backup publication must still refer to the open file.
    fn verify_file(&self, path: &Path) -> io::Result<()> {
        let current = same_file::Handle::from_path(path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "Cannot verify database '{}': {error}. Check storage and retry.",
                    path.display()
                ),
            )
        })?;
        if current != self.identity {
            return Err(io::Error::other(format!(
                "Database '{}' was replaced while LocalPaste was open. Keep any unsaved draft and restore the original file to this path before retrying.",
                path.display()
            )));
        }
        Ok(())
    }
}

impl Connection {
    /// Wrap an unowned redb instance whose location is unknown.
    ///
    /// # Returns
    /// A handle without automatic recovery.
    #[cfg(test)]
    pub(crate) fn unmanaged(db: Database) -> Self {
        Self {
            inner: Mutex::new(Some(Arc::new(OpenDatabase {
                inner: db,
                failed: Arc::new(AtomicBool::new(false)),
                identity: None,
                recovery: None,
            }))),
            recovery: None,
            write_gate: Mutex::new(()),
        }
    }

    /// Remember the file identity, including when the file is staged for migration.
    ///
    /// # Arguments
    /// - `db`: The open redb handle.
    /// - `path`: File used to establish the database identity.
    /// - `owner`: Directory lock shared by every live transaction.
    ///
    /// # Returns
    /// A connection that can reopen this file after an I/O failure.
    ///
    /// # Errors
    /// Returns an error if the file identity cannot be read.
    pub(super) fn owned(
        mut db: OpenDatabase,
        path: &Path,
        owner: Arc<OwnerLockGuard>,
    ) -> Result<Self, AppError> {
        let identity = db
            .identity
            .take()
            .ok_or_else(|| AppError::StorageMessage("Missing database file identity".into()))?;
        let recovery = Arc::new(Recovery {
            owner,
            identity,
            opening_path: path.to_owned(),
            published: OnceLock::new(),
        });
        db.recovery = Some(Arc::clone(&recovery));
        Ok(Self {
            inner: Mutex::new(Some(Arc::new(db))),
            recovery: Some(recovery),
            write_gate: Mutex::new(()),
        })
    }

    /// After startup repairs, a staged migration publishes the same inode as data.redb.
    pub(super) fn use_published_path(&self) {
        if let Some(recovery) = &self.recovery {
            recovery
                .published
                .get_or_init(|| recovery.owner.db_dir.join(REDB_FILE_NAME));
        }
    }

    /// Begin a consistent read and retain the connection until the transaction drops.
    ///
    /// # Errors
    /// Returns an error if the transaction cannot start or the connection cannot recover.
    ///
    /// # Returns
    /// A read transaction pinned to the open database.
    pub fn begin_read(&self) -> Result<ReadTransaction, AppError> {
        let (inner, owner) = self.begin(<Database as ReadableDatabase>::begin_read)?;
        Ok(ReadTransaction { inner, owner })
    }

    /// Begin a write after repairing a previously failed connection if needed.
    ///
    /// # Errors
    /// Returns an error if the transaction cannot start or the connection cannot recover.
    ///
    /// # Returns
    /// A write transaction that holds the connection until commit or drop.
    pub fn begin_write(&self) -> Result<WriteTransaction<'_>, AppError> {
        // redb checks for previous I/O errors before waiting for another
        // writer. Queue here so a writer checks recovery after that wait.
        let guard = self
            .write_gate
            .lock()
            .map_err(|_| AppError::StorageMessage("Database write lock poisoned".into()))?;
        let (inner, owner) = self.begin(Database::begin_write)?;
        Ok(WriteTransaction {
            inner,
            owner,
            _guard: guard,
        })
    }

    /// Close an idle failed handle before accepting the next request.
    /// A transaction that may have reached commit is never replayed.
    fn begin<T>(
        &self,
        start: impl Fn(&Database) -> Result<T, TransactionError>,
    ) -> Result<(T, Arc<OpenDatabase>), AppError> {
        let mut current = self
            .inner
            .lock()
            .map_err(|_| AppError::StorageMessage("Database connection lock poisoned".into()))?;
        if let Some(active) = current.as_ref() {
            if active.failed.load(Ordering::Acquire) {
                // redb closes the file even if transactions are still alive.
                // Wait for callers to release their leases before replacing it.
                if Arc::strong_count(active) > 1 {
                    return Err(StorageError::PreviousIo.into());
                }
                *current = None;
            }
        }
        if current.is_none() {
            *current = Some(Arc::new(self.reopen()?));
            tracing::info!("Reopened database after a previous I/O failure");
        }
        let db = current.as_ref().expect("connection recovered").clone();
        drop(current);
        Ok((start(&db.inner)?, db))
    }

    /// Open the same file at the active database path without creating a new store.
    fn reopen(&self) -> Result<OpenDatabase, AppError> {
        let recovery = self
            .recovery
            .as_ref()
            .expect("only an owned connection can require reopening");
        let path = recovery
            .checked_path()
            .map_err(|error| AppError::StorageMessage(error.to_string()))?;
        let mut db = super::open_existing_redb(path).map_err(|error| {
            AppError::StorageMessage(format!(
                "Could not reopen database '{}': {error}. Check storage and retry",
                path.display()
            ))
        })?;
        if db.identity.take().as_ref() != Some(&recovery.identity) {
            return Err(AppError::StorageMessage(format!(
                "Database '{}' changed while reopening",
                path.display()
            )));
        }
        db.recovery = Some(Arc::clone(recovery));
        Ok(db)
    }
}

/// A read transaction holding a lease on the active redb connection.
pub struct ReadTransaction {
    inner: redb::ReadTransaction,
    owner: Arc<OpenDatabase>,
}

impl ReadTransaction {
    /// Check that the backup series still belongs to this snapshot.
    ///
    /// # Returns
    /// Success while the source path names the captured database.
    ///
    /// # Errors
    /// Fails if the file disappeared or changed identity during the copy.
    pub(super) fn verify_backup_source(&self, path: &Path) -> Result<(), AppError> {
        if let Some(recovery) = &self.owner.recovery {
            recovery.verify_file(path).map_err(StorageError::Io)?;
        }
        Ok(())
    }
}

impl Deref for ReadTransaction {
    type Target = redb::ReadTransaction;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// A write transaction holding a lease until it commits or drops.
pub struct WriteTransaction<'connection> {
    inner: redb::WriteTransaction,
    owner: Arc<OpenDatabase>,
    // Drop the redb transaction and connection lease before letting queued
    // writers check whether the database needs to be reopened.
    _guard: MutexGuard<'connection, ()>,
}

impl WriteTransaction<'_> {
    /// Make the changes durable before releasing the database lease.
    ///
    /// # Errors
    /// Returns an error if the file disappeared, changed identity or redb cannot commit.
    ///
    /// # Returns
    /// Success once redb has committed the write.
    pub fn commit(self) -> Result<(), redb::CommitError> {
        if let Some(recovery) = &self.owner.recovery {
            recovery.checked_path().map_err(StorageError::Io)?;
        }
        self.inner.commit()
    }
}

impl Deref for WriteTransaction<'_> {
    type Target = redb::WriteTransaction;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::lock::acquire_owner_lock_for_lifetime, models::paste::Paste};
    use redb::TableDefinition;
    use std::fs::OpenOptions;

    /// A real file that can reject I/O without affecting other tests or the host.
    #[derive(Debug)]
    struct FaultingFile {
        file: FileBackend,
        full: Arc<AtomicBool>,
        fail_reads: Arc<AtomicBool>,
    }

    impl FaultingFile {
        fn writable(&self) -> io::Result<()> {
            if self.full.load(Ordering::SeqCst) {
                return Err(io::ErrorKind::StorageFull.into());
            }
            Ok(())
        }
    }

    impl StorageBackend for FaultingFile {
        fn len(&self) -> io::Result<u64> {
            self.file.len()
        }

        fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
            if self.fail_reads.load(Ordering::SeqCst) {
                return Err(io::Error::other("interrupted read"));
            }
            self.file.read(offset, out)
        }

        fn set_len(&self, len: u64) -> io::Result<()> {
            self.writable()?;
            self.file.set_len(len)
        }

        fn sync_data(&self) -> io::Result<()> {
            self.writable()?;
            self.file.sync_data()
        }

        fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
            self.writable()?;
            self.file.write(offset, data)
        }

        fn close(&self) -> io::Result<()> {
            self.file.close()
        }
    }

    fn faulting_connection(
        dir: &tempfile::TempDir,
    ) -> (Arc<Connection>, Arc<AtomicBool>, Arc<AtomicBool>) {
        let db_path = dir.path().to_str().unwrap();
        let guard = Arc::new(acquire_owner_lock_for_lifetime(db_path).unwrap());
        let path = dir.path().join(REDB_FILE_NAME);
        let full = Arc::new(AtomicBool::new(false));
        let fail_reads = Arc::new(AtomicBool::new(false));
        let file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        let identity = same_file::Handle::from_file(file.try_clone().unwrap()).unwrap();
        let backend = FaultingFile {
            file: FileBackend::new(file).unwrap(),
            full: full.clone(),
            fail_reads: fail_reads.clone(),
        };
        let faulting = OpenDatabase::from_backend(
            Database::builder().set_cache_size(256 * 1024),
            backend,
            identity,
            true,
        )
        .unwrap();
        let connection = Arc::new(Connection::owned(faulting, &path, guard).unwrap());
        (connection, full, fail_reads)
    }

    #[test]
    fn cold_read_recovers_without_an_intervening_write() {
        const TABLE: TableDefinition<u64, &[u8]> = TableDefinition::new("bodies");
        let dir = tempfile::TempDir::new().unwrap();
        let (connection, _, fail_reads) = faulting_connection(&dir);
        let write = connection.begin_write().unwrap();
        {
            let mut table = write.open_table(TABLE).unwrap();
            for key in 0..18 {
                table
                    .insert(key, vec![key as u8; 90_000].as_slice())
                    .unwrap();
            }
        }
        write.commit().unwrap();

        let read = |key| -> Result<u8, AppError> {
            let txn = connection.begin_read()?;
            let table = txn.open_table(TABLE)?;
            Ok(table.get(key)?.unwrap().value()[0])
        };
        assert_eq!(read(17).unwrap(), 17);
        fail_reads.store(true, Ordering::SeqCst);
        assert!(matches!(
            read(0),
            Err(AppError::Database(redb::Error::Io(_)))
        ));
        fail_reads.store(false, Ordering::SeqCst);
        assert_eq!(read(0).unwrap(), 0);
        assert!(acquire_owner_lock_for_lifetime(dir.path().to_str().unwrap()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn writes_require_the_open_database_at_its_original_path() {
        let (_root, path) = crate::test_support::setup_temp_db_path("store");
        let db = crate::test_support::open_test_database(&path);
        let file = Path::new(&path).join(REDB_FILE_NAME);
        let moved = file.with_file_name("moved");
        let rejected = Paste::new("unsaved draft".into(), "rejected".into());
        let saved = Paste::new("saved after retry".into(), "saved".into());
        std::fs::rename(&file, &moved).unwrap();
        assert!(db.pastes.create(&rejected).is_err());
        std::fs::write(&file, "replacement").unwrap();
        let failure = db.pastes.create(&rejected).unwrap_err().to_string();
        assert!(failure.contains("restore the original file"), "{failure}");
        assert_eq!(std::fs::read(&file).unwrap(), b"replacement");
        std::fs::rename(&moved, &file).unwrap();
        db.pastes.create(&saved).unwrap();
        drop(db);
        let db = crate::test_support::open_test_database(&path);
        assert!(db.pastes.get(&rejected.id).unwrap().is_none());
        assert_eq!(
            db.pastes.get(&saved.id).unwrap().unwrap().content,
            saved.content
        );
        std::fs::remove_file(file).unwrap();
        assert!(db.pastes.create(&rejected).is_err());
    }

    #[test]
    fn concurrent_writes_recover_after_disk_full_without_releasing_owner_lock() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().to_str().unwrap();
        let (connection, full, _) = faulting_connection(&dir);
        let db = crate::Database::from_shared(connection).unwrap();
        let another = db.share().unwrap();
        let saved = Paste::new("before disk full".into(), "saved".into());
        let failed = Paste::new("cannot be committed".into(), "failed".into());
        let retried = Paste::new("after freeing space".into(), "retried".into());
        db.pastes.create(&saved).unwrap();
        let in_flight = db.db.begin_read().unwrap();
        full.store(true, Ordering::SeqCst);
        const WRITERS: usize = 8;
        let start = std::sync::Barrier::new(WRITERS);
        std::thread::scope(|scope| {
            let writers: Vec<_> = (0..WRITERS)
                .map(|_| {
                    scope.spawn(|| {
                        start.wait();
                        db.pastes.create(&failed).unwrap_err()
                    })
                })
                .collect();
            let mut first_failure = 0;
            for writer in writers {
                match writer.join().unwrap() {
                    AppError::Database(redb::Error::Io(error))
                        if error.kind() == io::ErrorKind::StorageFull =>
                    {
                        first_failure += 1;
                    }
                    AppError::Database(redb::Error::PreviousIo) => {}
                    error => panic!("unexpected write failure: {error}"),
                }
            }
            assert_eq!(first_failure, 1);
        });
        full.store(false, Ordering::SeqCst);
        assert!(matches!(
            another.pastes.create(&retried),
            Err(AppError::Database(redb::Error::PreviousIo))
        ));
        drop(in_flight);
        another.pastes.create(&retried).unwrap();
        assert!(acquire_owner_lock_for_lifetime(db_path).is_err());
        assert!(db.pastes.get(&failed.id).unwrap().is_none());
        assert_eq!(
            db.pastes.get(&saved.id).unwrap().unwrap().content,
            saved.content
        );
        drop(another);
        drop(db);
        let reopened = crate::Database::new(db_path).unwrap();
        assert_eq!(
            reopened.pastes.get(&retried.id).unwrap().unwrap().content,
            retried.content
        );
    }
}
