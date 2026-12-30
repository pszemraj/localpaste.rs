//! Shared helpers for persisted paste-version snapshots.

use crate::error::AppError;
use crate::models::paste::VersionMeta;
use chrono::{DateTime, Utc};
use serde::Deserialize;

fn version_id_from_millis(ms: i64) -> u64 {
    ms.max(0) as u64
}

/// Build a deterministic content hash for snapshot de-duplication.
///
/// # Arguments
/// - `content`: Snapshot content to hash.
///
/// # Returns
/// Lowercase BLAKE3 hex digest.
fn content_hash_hex(content: &str) -> String {
    blake3::hash(content.as_bytes()).to_hex().to_string()
}

/// Build a version metadata row for a content snapshot at `now`.
///
/// # Arguments
/// - `content`: Snapshot content.
/// - `now`: Snapshot timestamp.
///
/// # Returns
/// A [`VersionMeta`] row for `content`.
fn version_meta_for_content(
    content: &str,
    language: Option<&str>,
    language_is_manual: bool,
    now: DateTime<Utc>,
) -> VersionMeta {
    VersionMeta {
        version_id_ms: version_id_from_millis(now.timestamp_millis()),
        created_at: now,
        content_hash: content_hash_hex(content),
        len: content.len(),
        language: language.map(ToString::to_string),
        language_is_manual,
    }
}

/// Build a monotonic version metadata row for a content snapshot at `now`.
///
/// When multiple snapshots are recorded within the same millisecond, this helper
/// ensures `version_id_ms` remains strictly increasing relative to `latest`.
///
/// # Arguments
/// - `content`: Snapshot content.
/// - `now`: Snapshot timestamp.
/// - `latest`: Most-recent persisted version metadata, if any.
///
/// # Returns
/// A monotonic [`VersionMeta`] suitable for persistence.
pub(crate) fn next_version_meta_for_content(
    content: &str,
    language: Option<&str>,
    language_is_manual: bool,
    now: DateTime<Utc>,
    latest: Option<&VersionMeta>,
) -> VersionMeta {
    let mut next = version_meta_for_content(content, language, language_is_manual, now);
    if let Some(latest) = latest {
        if next.version_id_ms <= latest.version_id_ms {
            next.version_id_ms = latest.version_id_ms.saturating_add(1);
        }
    }
    next
}

/// Decode serialized version metadata list bytes.
///
/// # Arguments
/// - `row`: Stored metadata for a paste or an undo token.
///
/// # Returns
/// Decoded metadata rows, or an empty vector when the row is absent.
///
/// # Errors
/// Returns an error when bytes are malformed/incompatible.
pub(crate) fn decode_version_meta_list(
    row: Option<redb::AccessGuard<'_, &'static [u8]>>,
) -> Result<Vec<VersionMeta>, AppError> {
    let Some(row) = row else {
        return Ok(Vec::new());
    };
    let bytes = row.value();
    if let Ok(items) = bincode::deserialize::<Vec<VersionMeta>>(bytes) {
        return Ok(items);
    }
    let legacy_items = bincode::deserialize::<Vec<LegacyVersionMeta>>(bytes)?;
    Ok(legacy_items.into_iter().map(VersionMeta::from).collect())
}

/// Encode a version metadata list for persistence.
///
/// # Arguments
/// - `items`: Version metadata rows to serialize.
///
/// # Returns
/// Serialized bytes suitable for redb storage.
///
/// # Errors
/// Returns an error when serialization fails.
pub(crate) fn encode_version_meta_list(items: &[VersionMeta]) -> Result<Vec<u8>, AppError> {
    Ok(bincode::serialize(items)?)
}

/// Check whether one small contiguous change leaves most of a paste intact.
/// A short paste replaced wholesale is still a replacement. Compare Unicode
/// scalars so shared UTF-8 lead bytes cannot disguise a replacement.
///
/// # Arguments
/// - `old`: Persisted body.
/// - `new`: Incoming body.
///
/// # Returns
/// Whether the edit can share a short-term checkpoint.
///
/// # Panics
/// The prefix offset must be a character boundary in both strings. Counting
/// only complete, identical characters guarantees this.
pub(super) fn is_incremental_edit(old: &str, new: &str) -> bool {
    const MAX_CHANGE: usize = 64;
    if old.is_empty() || new.is_empty() || old.len().abs_diff(new.len()) > MAX_CHANGE {
        return false;
    }
    let prefix = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    let suffix = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(ch, _)| ch.len_utf8())
        .sum::<usize>();
    let unchanged = prefix + suffix;
    let changed = old.len().max(new.len()) - unchanged;
    // A short replacement can still remove an entire command or sentence
    // inside a long note. Keep those versions even during a typing burst.
    let removed = &old[prefix..old.len() - suffix];
    changed <= MAX_CHANGE && changed < unchanged && removed.split_whitespace().nth(1).is_none()
}

/// Returns whether a new version should be persisted.
///
/// # Arguments
/// - `history`: Persisted versions in newest-first order.
/// - `next`: Candidate next metadata row.
/// - `min_interval_secs`: Minimum elapsed seconds required between snapshots.
///
/// # Returns
/// `true` when `next` should be persisted.
pub(crate) fn should_record_version(
    history: &[VersionMeta],
    next: &VersionMeta,
    min_interval_secs: u64,
) -> bool {
    // An empty recovery snapshot counts as a distinct revision for retention,
    // but it must not consume the interval for archiving a nonempty body.
    if history
        .first()
        .is_some_and(|last| last.content_hash == next.content_hash)
    {
        return false;
    }
    let Some(latest) = history.iter().find(|version| version.len != 0) else {
        return true;
    };

    // Check the sign before rounding a subsecond clock correction to zero.
    let elapsed = next.created_at.signed_duration_since(latest.created_at);
    elapsed < chrono::Duration::zero() || elapsed.num_seconds() as u64 >= min_interval_secs
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyVersionMeta {
    version_id_ms: u64,
    created_at: DateTime<Utc>,
    content_hash: String,
    len: usize,
}

impl From<LegacyVersionMeta> for VersionMeta {
    fn from(value: LegacyVersionMeta) -> Self {
        Self {
            version_id_ms: value.version_id_ms,
            created_at: value.created_at,
            content_hash: value.content_hash,
            len: value.len,
            language: None,
            language_is_manual: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_correction_keeps_archives_distinct_and_ids_ordered() {
        let future = DateTime::from_timestamp(3_600, 0).unwrap();
        let corrected = DateTime::from_timestamp(42, 0).unwrap();
        let last = next_version_meta_for_content("one", None, false, future, None);
        let subsecond = future - chrono::Duration::milliseconds(500);
        let earlier = next_version_meta_for_content("two", None, false, subsecond, Some(&last));
        let history = std::slice::from_ref(&last);
        assert!(should_record_version(history, &earlier, 300));
        let next = next_version_meta_for_content("two", None, false, corrected, Some(&last));
        assert!(should_record_version(history, &next, 300));
        assert!(next.version_id_ms > last.version_id_ms);
        let identical = next_version_meta_for_content("one", None, false, corrected, Some(&last));
        assert!(!should_record_version(history, &identical, 300));
    }
}
