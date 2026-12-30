//! Reopen a file-backed redb database after a failed I/O operation.

use super::{lock::OwnerLockGuard, REDB_FILE_NAME};
use crate::AppError;
use redb::{Database, ReadableDatabase, StorageError, TransactionError};
use std::{
    ops::Deref,
    path::Path,
    sync::{Arc, Mutex},
};

/// Share one redb connection and its recovery state across database accessors.
pub struct Connection {
    inner: Mutex<Option<Arc<OpenDatabase>>>,
    recovery: Option<Recovery>,
}

/// Drop redb before releasing its writer lock, even if a transaction outlives its accessor.
struct OpenDatabase {
    inner: Database,
    _owner: Option<Arc<OwnerLockGuard>>,
}

/// Preserve ownership and file identity while replacing redb's failed handle.
struct Recovery {
    owner: Arc<OwnerLockGuard>,
    identity: same_file::Handle,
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
                _owner: None,
            }))),
            recovery: None,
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
        db: Database,
        path: &Path,
        owner: Arc<OwnerLockGuard>,
    ) -> Result<Self, AppError> {
        let identity = same_file::Handle::from_path(path).map_err(|error| {
            AppError::StorageMessage(format!(
                "Could not identify database '{}': {error}",
                path.display()
            ))
        })?;
        Ok(Self {
            inner: Mutex::new(Some(Arc::new(OpenDatabase {
                inner: db,
                _owner: Some(owner.clone()),
            }))),
            recovery: Some(Recovery { owner, identity }),
        })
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
        Ok(ReadTransaction {
            inner,
            _owner: owner,
        })
    }

    /// Begin a write after repairing a previously failed connection if needed.
    ///
    /// # Errors
    /// Returns an error if the transaction cannot start or the connection cannot recover.
    ///
    /// # Returns
    /// A write transaction that holds the connection until commit or drop.
    pub fn begin_write(&self) -> Result<WriteTransaction, AppError> {
        let (inner, owner) = self.begin(Database::begin_write)?;
        Ok(WriteTransaction {
            inner,
            _owner: owner,
        })
    }

    /// Retry transaction creation once after closing an idle failed handle.
    /// A transaction that may have reached commit is never replayed.
    fn begin<T>(
        &self,
        start: impl Fn(&Database) -> Result<T, TransactionError>,
    ) -> Result<(T, Arc<OpenDatabase>), AppError> {
        let mut current = self
            .inner
            .lock()
            .map_err(|_| AppError::StorageMessage("Database connection lock poisoned".into()))?;
        if current.is_none() {
            *current = Some(Arc::new(self.reopen()?));
        }
        let db = current.as_ref().expect("connection initialized").clone();
        drop(current);
        let failure = match start(&db.inner) {
            Ok(txn) => return Ok((txn, db)),
            Err(error @ TransactionError::Storage(StorageError::PreviousIo))
                if self.recovery.is_some() =>
            {
                error
            }
            Err(error) => return Err(error.into()),
        };

        let failed = Arc::downgrade(&db);
        drop(db);
        let mut current = self
            .inner
            .lock()
            .map_err(|_| AppError::StorageMessage("Database connection lock poisoned".into()))?;
        if let Some(active) = current.as_ref() {
            if failed.as_ptr() == Arc::as_ptr(active) {
                // redb closes the file even if transactions are still alive.
                // Wait for callers to release their leases before replacing it.
                if Arc::strong_count(active) > 1 {
                    return Err(failure.into());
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
        let path = recovery.owner.db_dir.join(REDB_FILE_NAME);
        let open_error = |error: &dyn std::fmt::Display| {
            AppError::StorageMessage(format!(
                "Could not reopen database '{}': {error}. Check storage and retry",
                path.display()
            ))
        };
        let identity = same_file::Handle::from_path(&path).map_err(|error| open_error(&error))?;
        if identity != recovery.identity {
            return Err(open_error(
                &"the database file changed while LocalPaste was open",
            ));
        }
        Ok(OpenDatabase {
            inner: super::open_existing_redb(&path).map_err(|error| open_error(&error))?,
            _owner: Some(recovery.owner.clone()),
        })
    }
}

/// A read transaction holding a lease on the active redb connection.
pub struct ReadTransaction {
    inner: redb::ReadTransaction,
    _owner: Arc<OpenDatabase>,
}

impl Deref for ReadTransaction {
    type Target = redb::ReadTransaction;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

/// A write transaction holding a lease until it commits or drops.
pub struct WriteTransaction {
    inner: redb::WriteTransaction,
    _owner: Arc<OpenDatabase>,
}

impl WriteTransaction {
    /// Make the changes durable before releasing the database lease.
    ///
    /// # Errors
    /// Returns the original redb error if the commit fails.
    ///
    /// # Returns
    /// Success once redb has committed the write.
    pub fn commit(self) -> Result<(), redb::CommitError> {
        self.inner.commit()
    }
}

impl Deref for WriteTransaction {
    type Target = redb::WriteTransaction;

    fn deref(&self) -> &Self::Target {
        &self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::lock::acquire_owner_lock_for_lifetime, models::paste::Paste};
    use redb::StorageBackend;
    use std::{
        fs::{File, OpenOptions},
        io::{self, Read, Seek, SeekFrom, Write},
        sync::atomic::{AtomicBool, Ordering},
    };

    /// A real file that can reject writes without filling the machine's disk.
    #[derive(Debug)]
    struct FullDisk {
        file: Mutex<File>,
        full: Arc<AtomicBool>,
    }

    impl FullDisk {
        fn writable(&self) -> io::Result<()> {
            if self.full.load(Ordering::SeqCst) {
                return Err(io::ErrorKind::StorageFull.into());
            }
            Ok(())
        }
    }

    impl StorageBackend for FullDisk {
        fn len(&self) -> io::Result<u64> {
            Ok(self.file.lock().unwrap().metadata()?.len())
        }

        fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
            let mut file = self.file.lock().unwrap();
            file.seek(SeekFrom::Start(offset))?;
            file.read_exact(out)
        }

        fn set_len(&self, len: u64) -> io::Result<()> {
            self.writable()?;
            self.file.lock().unwrap().set_len(len)
        }

        fn sync_data(&self) -> io::Result<()> {
            self.writable()?;
            self.file.lock().unwrap().sync_data()
        }

        fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
            self.writable()?;
            let mut file = self.file.lock().unwrap();
            file.seek(SeekFrom::Start(offset))?;
            file.write_all(data)
        }
    }

    #[test]
    fn next_write_recovers_after_disk_full_without_releasing_owner_lock() {
        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().to_str().unwrap();
        let guard = Arc::new(acquire_owner_lock_for_lifetime(db_path).unwrap());
        let path = dir.path().join(REDB_FILE_NAME);
        let full = Arc::new(AtomicBool::new(false));
        let backend = FullDisk {
            file: Mutex::new(
                OpenOptions::new()
                    .create_new(true)
                    .read(true)
                    .write(true)
                    .open(&path)
                    .unwrap(),
            ),
            full: full.clone(),
        };
        let faulting = Database::builder().create_with_backend(backend).unwrap();
        let connection = Arc::new(Connection::owned(faulting, &path, guard).unwrap());
        let db = crate::Database::from_shared(connection).unwrap();
        let another = db.share().unwrap();
        let saved = Paste::new("before disk full".into(), "saved".into());
        let failed = Paste::new("cannot be committed".into(), "failed".into());
        let retried = Paste::new("after freeing space".into(), "retried".into());
        db.pastes.create(&saved).unwrap();
        let in_flight = db.db.begin_read().unwrap();
        full.store(true, Ordering::SeqCst);
        assert!(matches!(
            db.pastes.create(&failed),
            Err(AppError::Database(redb::Error::Io(error)))
                if error.kind() == io::ErrorKind::StorageFull
        ));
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
