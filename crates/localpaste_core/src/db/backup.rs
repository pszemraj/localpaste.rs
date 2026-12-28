//! Backup and restore helpers for redb databases.

use super::tables::{
    DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, FOLDERS,
    FOLDERS_DELETING, PASTES, PASTES_BY_UPDATED, PASTES_META, PASTES_META_STATE,
    PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META, REDB_FILE_NAME,
};
use super::time_util::unix_timestamp_seconds;
use crate::error::AppError;
use redb::{ReadableDatabase, ReadableTable};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::time::SystemTime;
use tempfile::TempPath;

/// Backup manager for a database path.
pub struct BackupManager {
    db_path: PathBuf,
    db_file_path: PathBuf,
}

impl BackupManager {
    /// Create a backup manager for the database path.
    ///
    /// # Returns
    /// A new [`BackupManager`] bound to `db_path`.
    pub fn new(db_path: &str) -> Self {
        let db_path = PathBuf::from(db_path);
        let db_file_path = db_path.join(REDB_FILE_NAME);
        Self {
            db_path,
            db_file_path,
        }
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
    /// The created backup file path, or an empty string when no database file exists.
    ///
    /// # Errors
    /// Returns an error when a storage operation or backup publication fails.
    pub fn create_backup(&self, db: &redb::Database) -> Result<String, AppError> {
        if !self.db_file_path.exists() {
            return Ok(String::new());
        }

        let timestamp = unix_timestamp_seconds(SystemTime::now())?;
        let staging_dir = tempfile::Builder::new()
            .prefix(".localpaste-backup-")
            .tempdir_in(&self.db_path)
            .map_err(|err| {
                AppError::StorageMessage(format!(
                    "Failed to prepare backup staging directory in {}: {err}",
                    self.db_path.display()
                ))
            })?;
        let staged = TempPath::from_path(staging_dir.path().join(REDB_FILE_NAME));

        let source_read = db.begin_read()?;
        let backup_db = redb::Database::create(&staged)?;
        let backup_write = backup_db.begin_write()?;
        Self::copy_bytes_table(&source_read, &backup_write, PASTES)?;
        Self::copy_bytes_table(&source_read, &backup_write, PASTES_META)?;
        Self::copy_bytes_table(&source_read, &backup_write, PASTES_META_STATE)?;
        Self::copy_bytes_table(&source_read, &backup_write, PASTE_VERSIONS_META)?;
        Self::copy_version_content_table(&source_read, &backup_write, PASTE_VERSIONS_CONTENT)?;
        Self::copy_bytes_table(&source_read, &backup_write, DELETED_PASTES)?;
        Self::copy_bytes_table(&source_read, &backup_write, DELETED_PASTE_VERSIONS_META)?;
        Self::copy_version_content_table(
            &source_read,
            &backup_write,
            DELETED_PASTE_VERSIONS_CONTENT,
        )?;
        Self::copy_bytes_table(&source_read, &backup_write, FOLDERS)?;
        Self::copy_unit_table(&source_read, &backup_write, FOLDERS_DELETING)?;
        Self::copy_updated_index_table(&source_read, &backup_write)?;
        backup_write.commit()?;
        drop(backup_db);
        drop(source_read);

        let backup_path = self.publish_backup(staged, timestamp)?;
        tracing::info!("Created database backup at: {:?}", backup_path);
        Ok(backup_path.to_string_lossy().to_string())
    }

    fn publish_backup(&self, mut staged: TempPath, timestamp: u64) -> Result<PathBuf, AppError> {
        let stem = format!("{REDB_FILE_NAME}.backup.{timestamp}");
        let mut suffix = 0;
        loop {
            let backup_path = self.db_path.join(if suffix == 0 {
                format!("{stem}.redb")
            } else {
                format!("{stem}.{suffix}.redb")
            });
            match staged.persist_noclobber(&backup_path) {
                Ok(()) => return Ok(backup_path),
                Err(err) if err.error.kind() == ErrorKind::AlreadyExists => {
                    staged = err.path;
                    suffix += 1;
                }
                Err(err) => {
                    return Err(AppError::StorageMessage(format!(
                        "Failed to publish backup at {}: {}",
                        backup_path.display(),
                        err.error
                    )));
                }
            }
        }
    }

    fn copy_bytes_table(
        source: &redb::ReadTransaction,
        destination: &redb::WriteTransaction,
        table: redb::TableDefinition<&str, &[u8]>,
    ) -> Result<(), AppError> {
        let Some(source_table) = Self::open_source_table(source, table)? else {
            return Ok(());
        };
        let mut destination_table = destination.open_table(table)?;

        for row in source_table.iter()? {
            let (key, value) = row?;
            let key_owned = key.value().to_string();
            let value_owned = value.value().to_vec();
            destination_table.insert(key_owned.as_str(), value_owned.as_slice())?;
        }

        Ok(())
    }

    fn copy_unit_table(
        source: &redb::ReadTransaction,
        destination: &redb::WriteTransaction,
        table: redb::TableDefinition<&str, ()>,
    ) -> Result<(), AppError> {
        let Some(source_table) = Self::open_source_table(source, table)? else {
            return Ok(());
        };
        let mut destination_table = destination.open_table(table)?;

        for row in source_table.iter()? {
            let (key, _) = row?;
            let key_owned = key.value().to_string();
            destination_table.insert(key_owned.as_str(), ())?;
        }

        Ok(())
    }

    fn copy_updated_index_table(
        source: &redb::ReadTransaction,
        destination: &redb::WriteTransaction,
    ) -> Result<(), AppError> {
        let Some(source_table) = Self::open_source_table(source, PASTES_BY_UPDATED)? else {
            return Ok(());
        };
        let mut destination_table = destination.open_table(PASTES_BY_UPDATED)?;

        for row in source_table.iter()? {
            let (key, _) = row?;
            let (reverse_millis, paste_id) = key.value();
            let paste_id_owned = paste_id.to_string();
            destination_table.insert((reverse_millis, paste_id_owned.as_str()), ())?;
        }

        Ok(())
    }

    fn copy_version_content_table(
        source: &redb::ReadTransaction,
        destination: &redb::WriteTransaction,
        table: redb::TableDefinition<(&str, u64), &[u8]>,
    ) -> Result<(), AppError> {
        let Some(source_table) = Self::open_source_table(source, table)? else {
            return Ok(());
        };
        let mut destination_table = destination.open_table(table)?;

        for row in source_table.iter()? {
            let (key, value) = row?;
            let (paste_id, version_id) = key.value();
            let paste_id_owned = paste_id.to_string();
            let value_owned = value.value().to_vec();
            destination_table.insert(
                (paste_id_owned.as_str(), version_id),
                value_owned.as_slice(),
            )?;
        }

        Ok(())
    }

    fn open_source_table<K, V>(
        source: &redb::ReadTransaction,
        table: redb::TableDefinition<K, V>,
    ) -> Result<Option<redb::ReadOnlyTable<K, V>>, AppError>
    where
        K: redb::Key + 'static,
        V: redb::Value + 'static,
    {
        match source.open_table(table) {
            Ok(table) => Ok(Some(table)),
            Err(redb::TableError::TableDoesNotExist(_)) => Ok(None),
            Err(err) => Err(err.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{unix_timestamp_seconds, BackupManager, REDB_FILE_NAME};
    use crate::db::paste::{CURRENT_PASTES_META_SCHEMA_VERSION, META_SCHEMA_VERSION_KEY};
    use crate::db::tables::{
        DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, PASTES,
        PASTES_META, PASTES_META_STATE,
    };
    use crate::db::TransactionOps;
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
    fn copy_failure_leaves_no_backup_or_staging_directory() {
        let dir = TempDir::new().expect("temp dir");
        let source_path = dir.path().join(REDB_FILE_NAME);
        let source = redb::Database::create(&source_path).expect("create source database");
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
