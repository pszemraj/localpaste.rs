//! Helper functions shared by paste storage operations.

use crate::db::tables::{
    PASTES_BY_UPDATED, PASTES_META, PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META,
};
use crate::db::versioning::{
    decode_version_meta_list, encode_version_meta_list, next_version_meta_for_content,
    should_record_version,
};
use crate::detection::auto_detect_language;
use crate::error::AppError;
use crate::models::paste::*;
use crate::semantic::{DerivedMeta, PasteKind};
use chrono::{DateTime, Utc};
use redb::ReadableTable;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashSet;

/// Converts a timestamp into a reverse-sorted key for newest-first indexes.
///
/// # Returns
/// A monotonic reverse key where newer timestamps produce smaller deltas from
/// `u64::MAX`.
pub(crate) fn reverse_timestamp_key(updated_at: DateTime<Utc>) -> u64 {
    // Pre-epoch timestamps are clamped to preserve total ordering semantics for
    // expected runtime data while avoiding negative->u64 underflow.
    let millis = updated_at.timestamp_millis().max(0) as u64;
    u64::MAX.saturating_sub(millis)
}

/// Write or remove a paste and its active indexes in a transaction.
///
/// # Arguments
/// - `txn`: Open write transaction.
/// - `pastes`: Canonical paste table in that transaction.
/// - `id`: Canonical row key.
/// - `old_recency_key`: Previous recency key for updates and removals.
/// - `paste`: New row when inserting or updating.
///
/// # Returns
/// `Ok(())` after updating all three tables.
///
/// # Errors
/// Returns an error on duplicate insert, encoding or table access failure.
pub(crate) fn write_paste_rows(
    txn: &redb::WriteTransaction,
    pastes: &mut redb::Table<&str, &[u8]>,
    id: &str,
    old_recency_key: Option<u64>,
    paste: Option<&Paste>,
) -> Result<(), AppError> {
    let mut updated = txn.open_table(PASTES_BY_UPDATED)?;
    let mut metas = txn.open_table(PASTES_META)?;
    let new_key = paste.map(|paste| reverse_timestamp_key(paste.updated_at));
    if let Some(old_key) = old_recency_key.filter(|&old_key| Some(old_key) != new_key) {
        let _ = updated.remove((old_key, id))?;
    }
    if let Some((paste, key)) = paste.zip(new_key) {
        if old_recency_key.is_none() && pastes.get(id)?.is_some() {
            return Err(AppError::StorageMessage(format!(
                "Paste id '{}' already exists",
                id
            )));
        }
        updated.insert((key, id), ())?;
        metas.insert(id, bincode::serialize(&PasteMeta::from(paste))?.as_slice())?;
        pastes.insert(id, bincode::serialize(paste)?.as_slice())?;
    } else {
        let _ = metas.remove(id)?;
        let _ = pastes.remove(id)?;
    }
    Ok(())
}

/// Open tables and metadata for a paste's history within one write.
pub(super) struct PasteVersionHistory<'txn, 'id> {
    table: redb::Table<'txn, &'static str, &'static [u8]>,
    pub(super) contents: redb::Table<'txn, (&'static str, u64), &'static [u8]>,
    pub(super) versions: Vec<VersionMeta>,
    id: &'id str,
}

impl<'txn, 'id> PasteVersionHistory<'txn, 'id> {
    /// Open version rows for a paste in the current write transaction.
    ///
    /// # Arguments
    /// - `txn`: The active write transaction.
    /// - `id`: Canonical paste id.
    ///
    /// # Returns
    /// Decoded metadata and the tables used to write versions.
    ///
    /// # Errors
    /// Returns an error on table access or when metadata cannot be decoded.
    pub(super) fn open(txn: &'txn redb::WriteTransaction, id: &'id str) -> Result<Self, AppError> {
        let table = txn.open_table(PASTE_VERSIONS_META)?;
        let contents = txn.open_table(PASTE_VERSIONS_CONTENT)?;
        let versions = decode_version_meta_list(table.get(id)?)?;
        Ok(Self {
            table,
            contents,
            versions,
            id,
        })
    }

    /// Record a new outgoing snapshot when it satisfies the archival policy.
    ///
    /// # Arguments
    /// - `content`: Outgoing content.
    /// - `language`: Outgoing language.
    /// - `manual`: Whether that language is locked.
    /// - `now`: Snapshot time.
    /// - `interval`: Autosave interval, or `None` for a restore.
    ///
    /// # Returns
    /// Whether a version was inserted.
    ///
    /// # Errors
    /// Returns an error when encoding or the stored write fails.
    pub(super) fn archive(
        &mut self,
        content: &str,
        language: Option<&str>,
        manual: bool,
        now: DateTime<Utc>,
        interval: Option<u64>,
    ) -> Result<bool, AppError> {
        if interval.is_some() && content.is_empty() {
            return Ok(false);
        }
        let latest = self.versions.first();
        let next = next_version_meta_for_content(content, language, manual, now, latest);
        let record = match interval {
            Some(min_secs) => should_record_version(&self.versions, &next, min_secs),
            None => !latest.is_some_and(|last| {
                last.content_hash == next.content_hash
                    && last.language == next.language
                    && last.language_is_manual == manual
            }),
        };
        if record {
            let bytes = bincode::serialize(content)?;
            self.contents
                .insert((self.id, next.version_id_ms), bytes.as_slice())?;
            self.versions.insert(0, next);
        }
        Ok(record)
    }

    /// Prune and persist version rows.
    ///
    /// # Arguments
    /// - `retention_limit`: Number of newest snapshots to keep. Zero removes the history row.
    ///
    /// # Returns
    /// `Ok(())` after pruning content and writing retained metadata.
    ///
    /// # Errors
    /// Returns an error on table access or metadata encoding.
    pub(super) fn persist(mut self, retention_limit: usize) -> Result<(), AppError> {
        let keep = retention_limit.min(self.versions.len());
        for pruned in self.versions.drain(keep..) {
            let _ = self.contents.remove((self.id, pruned.version_id_ms))?;
        }
        if retention_limit == 0 {
            self.table.remove(self.id)?;
            return Ok(());
        }
        let encoded = encode_version_meta_list(&self.versions)?;
        self.table.insert(self.id, encoded.as_slice())?;
        Ok(())
    }
}

/// Applies an [`UpdatePasteRequest`] onto an existing [`Paste`] in place.
///
/// This helper centralizes update semantics so server and GUI write paths keep
/// language/manual-mode behavior aligned.
///
/// # Arguments
/// - `paste`: Mutable paste row to update.
/// - `update`: Incoming patch payload.
///
/// # Returns
/// The outgoing body and language settings for history when the body changed.
pub(super) fn apply_update_request(
    paste: &mut Paste,
    update: UpdatePasteRequest,
) -> Option<(String, Option<String>, bool)> {
    let was_manual_before_update = paste.language_is_manual;
    let supplied_content = update.content.is_some();
    let previous = update
        .content
        .filter(|content| *content != paste.content)
        .map(|content| {
            paste.is_markdown = is_markdown_content(&content);
            (
                std::mem::replace(&mut paste.content, content),
                paste.language.clone(),
                was_manual_before_update,
            )
        });
    if let Some(name) = update.name {
        paste.name = name;
    }
    if let Some(language) = &update.language {
        paste.language = Some(language.clone());
        if update.language_is_manual.is_none() {
            paste.language_is_manual = true;
        }
    }
    if let Some(is_manual) = update.language_is_manual {
        paste.language_is_manual = is_manual;
    }
    let switched_manual_to_auto =
        was_manual_before_update && update.language_is_manual == Some(false);
    if update.language.is_none() && !paste.language_is_manual {
        if previous.is_some() || (switched_manual_to_auto && supplied_content) {
            paste.language = auto_detect_language(&paste.content);
        } else if switched_manual_to_auto {
            paste.language = None;
        }
    }

    if let Some(tags) = update.tags {
        paste.tags = tags;
    }

    paste.updated_at = Utc::now();
    previous
}

/// Returns `true` when a paste language satisfies the provided filter.
///
/// Both values are canonicalized first so aliases such as `cs`/`csharp` match.
///
/// # Arguments
/// - `language`: Persisted language label on the row, if any.
/// - `filter`: User-selected language filter, if any.
///
/// # Returns
/// `true` when no filter is set or when canonicalized labels match.
fn language_matches_filter(language: Option<&str>, filter: Option<&str>) -> bool {
    let Some(filter) = filter else {
        return true;
    };
    let canonical_filter = crate::detection::canonical::canonicalize(filter);
    language
        .map(crate::detection::canonical::canonicalize)
        .filter(|value| !value.is_empty())
        .map(|value| value == canonical_filter)
        .unwrap_or(false)
}

/// Returns `true` when metadata matches both folder and language filters.
///
/// # Arguments
/// - `meta`: Metadata row under evaluation.
/// - `folder_filter`: Optional folder id filter.
/// - `language_filter`: Optional language filter.
///
/// # Returns
/// `true` when all provided filters match.
pub(super) fn meta_matches_filters(
    meta: &PasteMeta,
    folder_filter: Option<&str>,
    language_filter: Option<&str>,
) -> bool {
    if let Some(folder_id) = folder_filter {
        if meta.folder_id.as_deref() != Some(folder_id) {
            return false;
        }
    }
    language_matches_filter(meta.language.as_deref(), language_filter)
}

/// Normalized input shared by matching and scoring all rows in a search.
pub(super) struct PreparedQuery<'a> {
    pub(super) literal: Cow<'a, str>,
    pub(super) case_sensitive: bool,
    canonical: String,
    terms: Vec<(String, String)>,
}

impl<'a> PreparedQuery<'a> {
    /// Prepare a trimmed query for the chosen scope and case policy.
    ///
    /// # Arguments
    /// - `query`: Trimmed search text.
    /// - `case_sensitive`: Whether literal matches must preserve case.
    /// - `scope`: Whether to prepare additional fields for metadata scoring.
    ///
    /// # Returns
    /// The literal text, with a canonical language form and terms when used.
    pub(super) fn new(query: &'a str, case_sensitive: bool, scope: SearchScope) -> Self {
        let literal = if case_sensitive {
            Cow::Borrowed(query)
        } else {
            Cow::Owned(query.to_lowercase())
        };
        let score_metadata = matches!(scope, SearchScope::All | SearchScope::Metadata);
        let language_key = |text: &str| {
            if score_metadata && !case_sensitive {
                crate::detection::canonical::canonicalize(text)
            } else {
                String::new()
            }
        };
        let canonical = language_key(&literal);
        let terms = if score_metadata {
            split_meta_query_terms(query, case_sensitive)
                .into_iter()
                .map(|term| (language_key(&term), term))
                .collect()
        } else {
            Vec::new()
        };
        Self {
            literal,
            case_sensitive,
            canonical,
            terms,
        }
    }
}

/// Score fields and optionally derived data for one row.
///
/// # Arguments
/// - `meta`: Indexed fields for this paste.
/// - `query`: Search text and terms prepared for this scan.
/// - `include_derived`: Whether body-derived hints can contribute to the score.
///
/// # Returns
/// A nonnegative ranking score.
pub(super) fn score_meta_match(
    meta: &PasteMeta,
    query: &PreparedQuery<'_>,
    include_derived: bool,
) -> i32 {
    let query_for_match = query.literal.as_ref();
    let case_sensitive = query.case_sensitive;
    let mut score = 0;
    let name_for_match = if case_sensitive {
        meta.name.as_str().to_string()
    } else {
        meta.name.to_lowercase()
    };
    let handle_for_match = if include_derived {
        meta.derived
            .handle
            .as_deref()
            .unwrap_or_default()
            .to_string()
    } else {
        String::new()
    };
    let derived_terms_for_match: Vec<String> = if include_derived {
        meta.derived
            .terms
            .iter()
            .map(|term| {
                if case_sensitive {
                    term.clone()
                } else {
                    term.to_lowercase()
                }
            })
            .collect()
    } else {
        Vec::new()
    };
    let handle_for_match = if case_sensitive {
        handle_for_match
    } else {
        handle_for_match.to_lowercase()
    };
    let tag_candidates: Vec<String> = meta
        .tags
        .iter()
        .map(|tag| {
            if case_sensitive {
                tag.clone()
            } else {
                tag.to_lowercase()
            }
        })
        .collect();
    let mut matched_query_terms = 0;

    if name_for_match.contains(query_for_match) {
        score += 12;
    }
    if include_derived && !handle_for_match.is_empty() && handle_for_match.contains(query_for_match)
    {
        score += 10;
    }
    if include_derived
        && derived_terms_for_match
            .iter()
            .any(|term| term.contains(query_for_match))
    {
        score += 8;
    }
    if tag_candidates
        .iter()
        .any(|tag| tag.contains(query_for_match))
    {
        score += 5;
    }
    if language_matches_query(
        meta.language.as_deref(),
        query_for_match,
        query.canonical.as_str(),
        case_sensitive,
    ) {
        score += 2;
    }
    if include_derived && kind_matches_query(meta.derived.kind, query_for_match, case_sensitive) {
        score += 3;
    }

    // Metadata search still uses derived semantic hints so multi-term retrieval
    // stays useful without scanning full content in hot paths.
    for (canonical, term) in &query.terms {
        let term = term.as_str();
        let mut term_matched = false;

        if name_for_match.contains(term) {
            score += 3;
            term_matched = true;
        }
        if include_derived && !handle_for_match.is_empty() && handle_for_match.contains(term) {
            score += 4;
            term_matched = true;
        }
        if include_derived
            && derived_terms_for_match
                .iter()
                .any(|candidate| candidate.contains(term))
        {
            score += 3;
            term_matched = true;
        }
        if tag_candidates.iter().any(|tag| tag.contains(term)) {
            score += 2;
            term_matched = true;
        }
        if include_derived && kind_matches_query(meta.derived.kind, term, case_sensitive) {
            score += 1;
            term_matched = true;
        }
        if language_matches_query(meta.language.as_deref(), term, canonical, case_sensitive) {
            score += 1;
            term_matched = true;
        }

        if term_matched {
            matched_query_terms += 1;
        }
    }

    if matched_query_terms > 1 {
        // Multi-term retrieval should prefer rows that cover more of the
        // query intent across metadata signals instead of over-rewarding one
        // strong partial match.
        score += matched_query_terms * 2;
    }

    score
}

/// Split a query into terms compared against names, tags, handles, and
/// derived terms.
///
/// The query splits at every character other than a letter, digit, `_`, or
/// `-` (in any script), so each part of a dotted or path-like query can match
/// on its own. Each part then goes through the derived-term normalization
/// ([`crate::semantic::normalize_term`]), so `--release`, `Note:`, and `Café`
/// match the stored terms `release`, `note`, and `café`. Case-sensitive search
/// only trims edge punctuation and keeps the query's case. Parts shorter than
/// two characters are skipped and repeats are dropped.
fn split_meta_query_terms(query: &str, case_sensitive: bool) -> HashSet<String> {
    let mut terms = HashSet::new();
    for part in query.split(|ch: char| !ch.is_alphanumeric() && ch != '_' && ch != '-') {
        let term = if case_sensitive {
            crate::semantic::trim_term_edges(part).to_string()
        } else {
            crate::semantic::normalize_term(part)
        };
        if term.chars().count() >= 2 {
            terms.insert(term);
        }
    }
    terms
}

fn language_matches_query(
    language: Option<&str>,
    query: &str,
    canonical_query: &str,
    case_sensitive: bool,
) -> bool {
    language
        .map(|lang| {
            if case_sensitive {
                return lang.contains(query);
            }
            let language_lower = lang.to_lowercase();
            let canonical_language = crate::detection::canonical::canonicalize(lang);
            language_lower.contains(query)
                || canonical_language.contains(query)
                || (!canonical_query.is_empty()
                    && (language_lower == canonical_query || canonical_language == canonical_query))
        })
        .unwrap_or(false)
}

fn kind_matches_query(kind: PasteKind, query: &str, case_sensitive: bool) -> bool {
    if kind == PasteKind::Short || matches!(kind, PasteKind::Other | PasteKind::Document) {
        return false;
    }
    let query = query.trim();
    if case_sensitive {
        kind.label().contains(query)
    } else {
        kind.label().to_ascii_lowercase().contains(query)
    }
}

/// Admit a candidate to the bounded ranking before projecting its payload.
///
/// # Arguments
/// - `results`: Current best matches.
/// - `key`: Score and update time of this match.
/// - `limit`: Maximum results retained.
/// - `project`: Construct the payload if the candidate enters the ranking.
pub(super) fn push_ranked_top_k<K: Ord, T>(
    results: &mut Vec<(K, T)>,
    key: K,
    limit: usize,
    project: impl FnOnce() -> T,
) {
    if results.len() < limit {
        results.push((key, project()));
        return;
    }

    if let Some(worst) = results.iter_mut().min_by(|a, b| a.0.cmp(&b.0)) {
        if key > worst.0 {
            *worst = (key, project());
        }
    }
}

fn contains_case_insensitive(haystack: &str, query_lower: &str) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    if query_lower.is_ascii() {
        return crate::text::find_ascii_case_insensitive_range(haystack, query_lower).is_some();
    }
    haystack.to_lowercase().contains(query_lower)
}

/// Match a literal substring; callers lowercase the query for insensitive matching.
///
/// # Arguments
/// - `haystack`: Candidate text.
/// - `query`: Query, lowercased when insensitive.
/// - `case_sensitive`: Whether casing must match exactly.
///
/// # Returns
/// True when the substring occurs under the requested case policy.
pub(super) fn contains_search(haystack: &str, query: &str, case_sensitive: bool) -> bool {
    if case_sensitive {
        haystack.contains(query)
    } else {
        contains_case_insensitive(haystack, query)
    }
}

/// The canonical bincode field order. Borrowing the length-prefixed body as
/// bytes lets folder scans skip it in constant time, even for multi-MiB pastes.
/// The legacy layout omits the manual flag (represented here by zero-byte ()).
#[derive(Deserialize)]
struct FolderRow<'a, Manual> {
    _id: &'a str,
    _name: &'a str,
    _body: &'a [u8],
    _language: Option<&'a str>,
    _manual: Manual,
    folder: Option<&'a str>,
    _created: DateTime<Utc>,
    _updated: DateTime<Utc>,
    _tags: Vec<&'a str>,
    _markdown: bool,
}

/// Read the assignment without decoding or allocating the paste body.
///
/// # Returns
/// The borrowed folder id, if assigned.
///
/// # Errors
/// Neither supported layout matches the row.
pub(super) fn folder_assignment(bytes: &[u8]) -> Result<Option<&str>, bincode::Error> {
    use bincode::Options;
    // Validate the suffix too. A legacy folder tag could otherwise be mistaken
    // for the manual flag of a current row.
    let format = bincode::DefaultOptions::new()
        .with_fixint_encoding()
        .reject_trailing_bytes();
    format
        .deserialize::<FolderRow<'_, bool>>(bytes)
        .map(|row| row.folder)
        .or_else(|error| {
            format
                .deserialize::<FolderRow<'_, ()>>(bytes)
                .map(|row| row.folder)
                .map_err(|_| error)
        })
}

/// Deserializes a [`Paste`] row, with compatibility for legacy serialized rows.
///
/// # Returns
/// A decoded [`Paste`] value.
///
/// # Errors
/// Returns the primary deserialization error when neither current nor legacy
/// wire formats can be decoded.
pub(crate) fn deserialize_paste(bytes: &[u8]) -> Result<Paste, bincode::Error> {
    deserialize_current_or_legacy::<Paste, LegacyPaste>(bytes, Paste::from)
}

/// Deserializes a [`PasteMeta`] row from storage bytes.
///
/// # Returns
/// A decoded [`PasteMeta`] value.
///
/// # Errors
/// Returns a bincode error when the row bytes are malformed or incompatible.
pub(super) fn deserialize_meta(bytes: &[u8]) -> Result<PasteMeta, bincode::Error> {
    deserialize_current_or_legacy::<PasteMeta, LegacyPasteMeta>(bytes, PasteMeta::from)
}

fn deserialize_current_or_legacy<T, L>(
    bytes: &[u8],
    upgrade_legacy: impl FnOnce(L) -> T,
) -> Result<T, bincode::Error>
where
    T: DeserializeOwned,
    L: DeserializeOwned,
{
    bincode::deserialize::<T>(bytes).or_else(|err| {
        bincode::deserialize::<L>(bytes)
            .map(upgrade_legacy)
            .map_err(|_| err)
    })
}

#[derive(Serialize, Deserialize)]
struct LegacyPaste {
    id: String,
    name: String,
    content: String,
    language: Option<String>,
    folder_id: Option<String>,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
    tags: Vec<String>,
    is_markdown: bool,
}

#[derive(Serialize, Deserialize)]
struct LegacyPasteMeta {
    id: String,
    name: String,
    language: Option<String>,
    folder_id: Option<String>,
    updated_at: DateTime<Utc>,
    tags: Vec<String>,
    content_len: usize,
    is_markdown: bool,
}

impl From<LegacyPaste> for Paste {
    fn from(old: LegacyPaste) -> Self {
        let LegacyPaste {
            id,
            name,
            content,
            language,
            folder_id,
            created_at,
            updated_at,
            tags,
            is_markdown,
        } = old;
        Self {
            id,
            name,
            content,
            language,
            language_is_manual: false,
            folder_id,
            created_at,
            updated_at,
            tags,
            is_markdown,
        }
    }
}

impl From<LegacyPasteMeta> for PasteMeta {
    fn from(old: LegacyPasteMeta) -> Self {
        let LegacyPasteMeta {
            id,
            name,
            language,
            folder_id,
            updated_at,
            tags,
            content_len,
            is_markdown,
        } = old;
        Self {
            id,
            name,
            language,
            folder_id,
            updated_at,
            tags,
            content_len,
            is_markdown,
            derived: DerivedMeta::default(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{reverse_timestamp_key, score_meta_match, split_meta_query_terms, PreparedQuery};
    use crate::models::paste::{PasteMeta, SearchScope};
    use crate::semantic::{DerivedMeta, PasteKind};
    use chrono::{TimeZone, Utc};

    #[test]
    fn literal_search_preserves_empty_ascii_and_unicode_policies() {
        assert!(super::contains_search("", "", false));
        assert!(super::contains_search("", "", true));
        assert!(super::contains_search("É NeEdLe", "needle", false));
        assert!(!super::contains_search("İstanbul", "i", false));
        assert!(super::contains_search("ÉCOLE", "école", false));
        assert!(!super::contains_search("short", "longer needle", false));
        assert!(!super::contains_search("Needle", "needle", true));
    }

    #[test]
    fn literal_scopes_only_prepare_the_literal_query() {
        for scope in [SearchScope::Title, SearchScope::Body] {
            let query = PreparedQuery::new("Café notes", false, scope);
            assert_eq!(query.literal, "café notes");
            assert!(query.terms.is_empty());
            assert!(query.canonical.is_empty());
        }
    }

    #[test]
    fn reverse_timestamp_key_clamps_pre_epoch_values() {
        let pre_epoch = Utc
            .with_ymd_and_hms(1960, 1, 1, 0, 0, 0)
            .single()
            .expect("valid timestamp");
        assert_eq!(reverse_timestamp_key(pre_epoch), u64::MAX);
    }

    #[test]
    fn language_filter_aliases_match_canonical_values() {
        assert!(super::language_matches_filter(Some("csharp"), Some("cs")));
        assert!(super::language_matches_filter(Some("cs"), Some("csharp")));
        assert!(super::language_matches_filter(Some("bash"), Some("shell")));
        assert!(super::language_matches_filter(
            Some("pwsh"),
            Some("powershell")
        ));
    }

    #[test]
    fn search_language_scoring_respects_aliases() {
        let base = PasteMeta {
            id: "id-1".to_string(),
            name: "sample".to_string(),
            language: None,
            folder_id: None,
            updated_at: Utc::now(),
            tags: Vec::new(),
            content_len: 10,
            is_markdown: false,
            derived: DerivedMeta::default(),
        };

        let cs_meta = PasteMeta {
            language: Some("cs".to_string()),
            ..base.clone()
        };
        let csharp_meta = PasteMeta {
            language: Some("csharp".to_string()),
            ..base.clone()
        };
        let css_meta = PasteMeta {
            language: Some("css".to_string()),
            ..base
        };

        let csharp = PreparedQuery::new("csharp", false, SearchScope::Metadata);
        let cs = PreparedQuery::new("cs", false, SearchScope::Metadata);
        // The whole label and its single term score in either alias direction.
        assert_eq!(score_meta_match(&cs_meta, &csharp, true), 3);
        assert_eq!(score_meta_match(&csharp_meta, &cs, true), 3);
        assert_eq!(score_meta_match(&css_meta, &csharp, true), 0);
    }

    #[test]
    fn score_meta_match_prefers_handle_then_terms_then_tags_then_language() {
        let base = PasteMeta {
            id: "id-1".to_string(),
            name: "random-slug".to_string(),
            language: None,
            folder_id: None,
            updated_at: Utc::now(),
            tags: Vec::new(),
            content_len: 10,
            is_markdown: false,
            derived: DerivedMeta::default(),
        };

        let by_handle = PasteMeta {
            derived: DerivedMeta {
                kind: PasteKind::Code,
                handle: Some("cargo test".to_string()),
                terms: Vec::new(),
            },
            ..base.clone()
        };
        let by_terms = PasteMeta {
            derived: DerivedMeta {
                kind: PasteKind::Code,
                handle: None,
                terms: vec!["cargo".to_string(), "test".to_string()],
            },
            ..base.clone()
        };
        let by_tag = PasteMeta {
            tags: vec!["cargo-test".to_string()],
            ..base.clone()
        };
        let by_language = PasteMeta {
            language: Some("test".to_string()),
            ..base
        };

        let cargo_test = PreparedQuery::new("cargo test", false, SearchScope::Metadata);
        let test = PreparedQuery::new("test", false, SearchScope::Metadata);
        let handle_score = score_meta_match(&by_handle, &cargo_test, true);
        let term_score = score_meta_match(&by_terms, &cargo_test, true);
        let tag_score = score_meta_match(&by_tag, &cargo_test, true);
        let language_score = score_meta_match(&by_language, &test, true);

        assert!(handle_score > term_score);
        assert!(term_score > tag_score);
        assert!(tag_score > language_score);
    }

    #[test]
    fn split_meta_query_terms_dedupes_and_skips_short_tokens() {
        assert_eq!(
            split_meta_query_terms(" --cargo test  c c Cargo ", false),
            ["cargo".into(), "test".into()].into()
        );
        assert_eq!(
            split_meta_query_terms(" Docker-compose Postgres docker-compose ", true),
            [
                "Docker-compose".into(),
                "Postgres".into(),
                "docker-compose".into()
            ]
            .into()
        );
    }
}
