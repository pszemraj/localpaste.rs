//! Application error types for core storage and domain logic.
use std::io;
use thiserror::Error;

/// Top-level application error type.
#[derive(Error, Debug)]
pub enum AppError {
    #[error("Database error: {0}")]
    Database(#[from] redb::Error),

    #[error("Storage error: {0}")]
    StorageMessage(String),

    #[error("Serialization error: {0}")]
    Serialization(#[from] bincode::Error),

    #[error("Not found")]
    NotFound,

    #[error("Bad request: {0}")]
    BadRequest(String),

    #[error("Payload too large: {0}")]
    PayloadTooLarge(String),

    #[error("Locked: {0}")]
    Locked(String),

    #[error("Missing version content for paste '{paste_id}' version {version_id_ms}")]
    VersionContentMissing {
        paste_id: String,
        version_id_ms: u64,
    },

    #[error("Internal server error")]
    Internal,
}

impl AppError {
    /// Preserve the I/O error kind while adding context about the file operation.
    ///
    /// # Arguments
    /// - `context`: The file operation that failed.
    /// - `error`: The original I/O failure.
    ///
    /// # Returns
    /// A storage error with the original kind and the contextual message.
    pub(crate) fn storage_io(context: impl std::fmt::Display, error: io::Error) -> Self {
        redb::StorageError::Io(io::Error::new(error.kind(), format!("{context}: {error}"))).into()
    }

    /// Report whether the failed write exhausted the volume or its quota.
    ///
    /// # Returns
    /// Whether the stored failure was a capacity or quota error.
    pub(crate) fn is_out_of_space(&self) -> bool {
        matches!(
            self,
            Self::Database(redb::Error::Io(error))
                if matches!(error.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)
        )
    }
}

impl From<redb::DatabaseError> for AppError {
    fn from(value: redb::DatabaseError) -> Self {
        Self::Database(value.into())
    }
}

impl From<redb::TransactionError> for AppError {
    fn from(value: redb::TransactionError) -> Self {
        Self::Database(value.into())
    }
}

impl From<redb::TableError> for AppError {
    fn from(value: redb::TableError) -> Self {
        Self::Database(value.into())
    }
}

impl From<redb::StorageError> for AppError {
    fn from(value: redb::StorageError) -> Self {
        Self::Database(value.into())
    }
}

impl From<redb::CommitError> for AppError {
    fn from(value: redb::CommitError) -> Self {
        Self::Database(value.into())
    }
}
