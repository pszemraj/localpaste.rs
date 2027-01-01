//! Back up existing stores before startup schema changes.

use super::{backup::BackupManager, paste, Connection};
use crate::db::tables::{
    DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, FOLDERS,
    FOLDERS_DELETING, PASTES, PASTES_BY_UPDATED, PASTES_META, PASTES_META_STATE,
    PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META,
};
use crate::AppError;
use std::path::Path;

/// Check for a correctly typed table without creating it.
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

/// Check the persisted version marker for the derived metadata projection.
///
/// # Returns
/// Whether the marker matches the current projection version.
///
/// # Errors
/// Returns an error when a present marker table cannot be read.
pub(super) fn meta_index_schema_current(
    read_txn: &redb::ReadTransaction,
) -> Result<bool, AppError> {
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

/// Distinguish an index refresh from repairing a store with missing tables.
#[derive(PartialEq, Eq)]
enum StartupSchema {
    Current,
    StaleProjection,
    MissingTables,
}

/// Inspect the schema without changing it.
fn startup_schema(db: &Connection) -> Result<StartupSchema, AppError> {
    let read_txn = db.begin_read()?;
    if !table_exists(&read_txn, PASTES)? {
        return Err(AppError::StorageMessage(
            "Existing database is missing the pastes table. Restore a verified backup to a separate directory.".into(),
        ));
    }
    let all_tables_present = table_exists(&read_txn, PASTES_META)?
        && table_exists(&read_txn, PASTES_META_STATE)?
        && table_exists(&read_txn, PASTES_BY_UPDATED)?
        && table_exists(&read_txn, PASTE_VERSIONS_META)?
        && table_exists(&read_txn, PASTE_VERSIONS_CONTENT)?
        && table_exists(&read_txn, DELETED_PASTES)?
        && table_exists(&read_txn, DELETED_PASTE_VERSIONS_META)?
        && table_exists(&read_txn, DELETED_PASTE_VERSIONS_CONTENT)?
        && table_exists(&read_txn, FOLDERS)?
        && table_exists(&read_txn, FOLDERS_DELETING)?;

    if !all_tables_present {
        Ok(StartupSchema::MissingTables)
    } else if !meta_index_schema_current(&read_txn)? {
        Ok(StartupSchema::StaleProjection)
    } else {
        Ok(StartupSchema::Current)
    }
}

/// Create a pre-repair snapshot in its own bounded series.
///
/// # Arguments
/// - `db_file`: Authoritative database path.
/// - `db`: Connection to that database.
///
/// # Returns
/// Success after the snapshot is published.
///
/// # Errors
/// Returns an error if the snapshot cannot be written or published.
pub(super) fn create_snapshot(db_file: &Path, db: &Connection) -> Result<(), AppError> {
    let backup_manager = BackupManager::for_startup_repair(db_file);
    let backup_path = backup_manager.create_backup(db)?;
    if !backup_path.is_empty() {
        tracing::info!(
            "Created startup schema backup before repairing database metadata at {}",
            backup_path
        );
    }
    Ok(())
}

/// Capture a pre-repair snapshot of the existing store.
pub(super) type Backup = fn(&Path, &Connection) -> Result<(), AppError>;

/// Validate the schema and take a snapshot before repair when needed.
///
/// # Arguments
/// - `db_file`: Authoritative database path.
/// - `db`: Connection to that database.
/// - `backup`: Snapshot writer.
///
/// # Returns
/// Success when any required backup exists or an index-only rebuild succeeded.
///
/// # Errors
/// Returns an error if a required backup or index rebuild fails.
pub(super) fn prepare_repair(
    db_file: &Path,
    db: &Connection,
    backup: Backup,
) -> Result<(), AppError> {
    let schema = startup_schema(db)?;
    if schema == StartupSchema::Current {
        return Ok(());
    }
    let Err(error) = backup(db_file, db) else {
        return Ok(());
    };
    if schema != StartupSchema::StaleProjection || !error.is_out_of_space() {
        return Err(AppError::StorageMessage(format!(
            "Failed to create startup backup before database schema repair: {error}"
        )));
    }
    tracing::warn!(
        path = %db_file.display(),
        "Could not back up before rebuilding derived indexes: {error}. Proceeding with an index-only rebuild."
    );
    paste::PasteDb::rebuild_meta_index_for(db).map_err(|error| {
        AppError::StorageMessage(format!(
            "Could not rebuild derived indexes in '{}': {error}. Free disk space and retry startup.",
            db_file.display()
        ))
    })
}
