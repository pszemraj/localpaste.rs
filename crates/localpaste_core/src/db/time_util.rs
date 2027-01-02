//! Database timestamps.

use crate::error::AppError;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// # Returns
/// Elapsed wall-clock time since the Unix epoch.
///
/// # Errors
/// Returns a storage error for a pre-epoch clock.
pub(super) fn duration_since_epoch(now: SystemTime) -> Result<Duration, AppError> {
    now.duration_since(UNIX_EPOCH).map_err(|err| {
        AppError::StorageMessage(format!(
            "Failed to compute database timestamp from system clock: {err}"
        ))
    })
}
