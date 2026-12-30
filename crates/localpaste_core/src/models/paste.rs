//! Paste-related data models and language detection.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::detection::auto_detect_language;
use crate::semantic::DerivedMeta;

/// Paste metadata stored in the database and returned by the API.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paste {
    pub id: String,
    pub name: String,
    pub content: String,
    pub language: Option<String>,
    /// Language lock flag.
    ///
    /// `true` means the stored language is locked against automatic
    /// re-detection. This can come from explicit user choice or from
    /// create-time detection resolving a concrete language.
    #[serde(default)]
    pub language_is_manual: bool,
    pub folder_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub tags: Vec<String>,
    pub is_markdown: bool,
}

/// Lightweight paste metadata used by GUI list/search paths.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PasteMeta {
    pub id: String,
    pub name: String,
    pub language: Option<String>,
    pub folder_id: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub tags: Vec<String>,
    pub content_len: usize,
    pub is_markdown: bool,
    #[serde(default)]
    pub derived: DerivedMeta,
}

/// Unsaved editor state to preserve when restoring a historical snapshot.
/// Names and tags belong to the paste itself, not to historical versions.
#[derive(Debug)]
pub struct RestoreDraft {
    pub content: String,
    pub language: Option<String>,
    pub language_is_manual: bool,
    pub name: Option<String>,
    pub tags: Option<Vec<String>>,
}

/// Request payload for creating a paste.
#[derive(Debug, Deserialize)]
pub struct CreatePasteRequest {
    pub content: String,
    pub language: Option<String>,
    pub language_is_manual: Option<bool>,
    pub folder_id: Option<String>,
    pub tags: Option<Vec<String>>,
    pub name: Option<String>,
}

/// Request payload for updating a paste.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct UpdatePasteRequest {
    pub content: Option<String>,
    pub name: Option<String>,
    pub language: Option<String>,
    pub language_is_manual: Option<bool>,
    pub folder_id: Option<String>,
    pub tags: Option<Vec<String>>,
}

/// Query parameters for searching pastes.
#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    pub q: String,
    pub folder_id: Option<String>,
    pub language: Option<String>,
    pub limit: Option<usize>,
    pub case_sensitive: Option<bool>,
}

/// Fields inspected by an in-process search. HTTP and CLI searches keep their existing contract.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SearchScope {
    /// Match titles, metadata, and raw body content using the existing ranking.
    #[default]
    All,
    /// Match only the user-visible title without loading bodies.
    Title,
    /// Match the stored metadata projection, including derived search terms.
    Metadata,
    /// Match only raw body content.
    Body,
}

/// Search behavior flags shared by full-content and metadata-only search.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchOptions {
    pub case_sensitive: bool,
}

/// Field scope and caller-defined metadata filter for a scoped search.
///
/// The predicate runs before canonical bodies are loaded, scored, or included
/// in the result limit.
pub struct ScopedSearchFilter<'a, T> {
    /// Fields eligible to match the query.
    pub scope: SearchScope,
    /// Additional metadata constraint applied before body reads and ranking.
    pub predicate: &'a dyn Fn(&PasteMeta) -> bool,
    /// Stop scanning at the next row and discard partial matches when true.
    pub canceled: &'a dyn Fn() -> bool,
    /// Build a result from metadata and the body, when the scope already loaded it.
    pub project: &'a dyn Fn(PasteMeta, Option<&str>) -> T,
}

impl From<SearchScope> for ScopedSearchFilter<'_, PasteMeta> {
    fn from(scope: SearchScope) -> Self {
        Self {
            scope,
            predicate: &|_| true,
            canceled: &|| false,
            project: &|meta, _| meta,
        }
    }
}

/// Query parameters for listing pastes.
#[derive(Debug, Deserialize)]
pub struct ListQuery {
    pub limit: Option<usize>,
    pub folder_id: Option<String>,
    /// Continue after a cursor from a previous page of the same list.
    pub cursor: Option<String>,
}

/// Metadata row for a persisted historical version of a paste.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionMeta {
    pub version_id_ms: u64,
    pub created_at: DateTime<Utc>,
    pub content_hash: String,
    pub len: usize,
    pub language: Option<String>,
    #[serde(default)]
    pub language_is_manual: bool,
}

/// Full snapshot payload for a historical version of a paste.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VersionSnapshot {
    pub paste_id: String,
    pub version_id_ms: u64,
    pub created_at: DateTime<Utc>,
    pub content_hash: String,
    pub len: usize,
    pub language: Option<String>,
    #[serde(default)]
    pub language_is_manual: bool,
    pub content: String,
}

/// Persisted tombstone for a deleted paste undo token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeletedPasteRecord {
    pub paste: Paste,
    pub expires_at_ms: i64,
}

/// Query parameters for listing paste versions.
#[derive(Debug, Deserialize)]
pub struct VersionListQuery {
    pub limit: Option<usize>,
}

/// Request payload for duplicating a paste from a historical version.
#[derive(Debug, Deserialize)]
pub struct DuplicateVersionRequest {
    pub name: Option<String>,
}

impl Paste {
    /// Create a new paste with explicit language/manual-state values.
    ///
    /// This constructor is used by callers that already resolved language and
    /// want to avoid duplicate detection work during creation paths.
    ///
    /// # Arguments
    /// - `content`: Paste content.
    /// - `name`: Paste display name.
    /// - `language`: Precomputed or manually provided language label.
    /// - `language_is_manual`: Whether language should be treated as user-managed.
    ///
    /// # Returns
    /// A new [`Paste`] instance.
    pub fn new_with_language(
        content: String,
        name: String,
        language: Option<String>,
        language_is_manual: bool,
    ) -> Self {
        let now = Utc::now();
        let is_markdown = is_markdown_content(&content);
        Self {
            id: Uuid::new_v4().to_string(),
            name,
            content,
            language,
            language_is_manual,
            folder_id: None,
            created_at: now,
            updated_at: now,
            tags: Vec::new(),
            is_markdown,
        }
    }

    /// Create a new paste with inferred language and defaults.
    ///
    /// Content too short for [`auto_detect_language`] starts unresolved in auto
    /// mode, so a later content edit detects it.
    ///
    /// # Arguments
    /// - `content`: Paste content.
    /// - `name`: Paste display name.
    ///
    /// # Returns
    /// A new [`Paste`] instance.
    pub fn new(content: String, name: String) -> Self {
        let language = auto_detect_language(&content);
        // When creation-time detection resolves a concrete language, persist it
        // as a locked choice to avoid repeated re-detect churn on subsequent edits.
        let language_is_manual = language.is_some();
        Self::new_with_language(content, name, language, language_is_manual)
    }
}

impl From<&Paste> for PasteMeta {
    fn from(value: &Paste) -> Self {
        Self {
            id: value.id.clone(),
            name: value.name.clone(),
            language: value.language.clone(),
            folder_id: value.folder_id.clone(),
            updated_at: value.updated_at,
            tags: value.tags.clone(),
            content_len: value.content.len(),
            is_markdown: value.is_markdown,
            derived: crate::semantic::derive(value.content.as_str(), value.language.as_deref()),
        }
    }
}

/// Normalize an optional language filter value.
///
/// # Returns
/// Lowercased language when non-empty after trimming, otherwise `None`.
pub fn normalize_language_filter(language: Option<&str>) -> Option<String> {
    language
        .map(crate::detection::canonical::canonicalize)
        .filter(|value| !value.is_empty())
}

/// Recognize an ATX Markdown heading with one to six leading hash marks.
///
/// # Returns
/// Whether `line` begins with a valid ATX heading marker followed by a space.
pub(crate) fn is_markdown_heading_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    let hash_count = bytes.iter().take_while(|byte| **byte == b'#').count();
    if hash_count == 0 || hash_count > 6 {
        return false;
    }
    bytes.get(hash_count) == Some(&b' ')
}

/// Recognize a decimal Markdown list marker followed by a space.
///
/// # Returns
/// Whether a line begins with an ordered list item using `.` or `)`.
pub(crate) fn is_markdown_ordered_list_line(line: &str) -> bool {
    let bytes = line.as_bytes();
    let digits = bytes
        .iter()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return false;
    }
    matches!(bytes.get(digits), Some(b'.' | b')')) && bytes.get(digits + 1) == Some(&b' ')
}

fn is_markdown_list_line(line: &str) -> bool {
    ((line.starts_with("- ") || line.starts_with("* ") || line.starts_with("+ "))
        && !line.contains(": "))
        || is_markdown_ordered_list_line(line)
}

/// Heuristic markdown detection used for persisted paste metadata.
///
/// This intentionally avoids broad character checks (such as raw `#`) that
/// produce false positives in source/config formats.
///
/// # Returns
/// `true` when the content appears to use markdown structure markers.
pub fn is_markdown_content(content: &str) -> bool {
    if content.trim().is_empty() {
        return false;
    }
    if content.contains("```") || content.contains("](") {
        return true;
    }
    content.lines().any(|line| {
        let trimmed = line.trim_start();
        is_markdown_heading_line(trimmed)
            || trimmed.starts_with("> ")
            || is_markdown_list_line(trimmed)
    })
}
