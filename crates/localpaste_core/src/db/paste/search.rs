//! Scoped search over canonical bodies or the metadata projection.

use super::helpers::{
    contains_search, meta_matches_filters, push_ranked_top_k, score_meta_match, PreparedQuery,
};
use super::*;

/// Order whole-query hits before metadata matches on individual terms.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum MatchQuality {
    Partial,
    BodyPhrase,
    BodyLiteral,
    TitleSubstring,
    ExactTag,
    TitleLiteral,
}

/// Prefer a whole title word over an exact tag, and an exact tag over a
/// substring inside a longer title word. Generated names need a full match.
fn metadata_quality(meta: &PasteMeta, query: &PreparedQuery<'_>) -> MatchQuality {
    use crate::text::is_word_boundary;
    let literal = query.literal.as_ref();
    let mut quality = MatchQuality::Partial;
    if contains_search(&meta.name, literal, query.case_sensitive) {
        let folded;
        let title = if query.case_sensitive {
            &meta.name
        } else {
            folded = meta.name.to_lowercase();
            &folded
        };
        if title == literal {
            return MatchQuality::TitleLiteral;
        }
        if !crate::naming::is_generated_name(&meta.name) {
            if title.match_indices(literal).any(|(start, _)| {
                (start == 0 || title[..start].ends_with(is_word_boundary))
                    && (start + literal.len() == title.len()
                        || title[start + literal.len()..].starts_with(is_word_boundary))
            }) {
                return MatchQuality::TitleLiteral;
            }
            quality = MatchQuality::TitleSubstring;
        }
    }
    if meta
        .tags
        .iter()
        .any(|tag| tag == literal || (!query.case_sensitive && tag.to_lowercase() == literal))
    {
        MatchQuality::ExactTag
    } else {
        quality
    }
}

impl PasteDb {
    /// Search the full store with a caller filter and result projection.
    ///
    /// The caller filter runs against persisted metadata before canonical bodies
    /// are loaded or ranked. This lets smart collections constrain a full-store
    /// search without losing matches beyond an unfiltered result limit.
    ///
    /// # Arguments
    /// - `query`: Search text, trimmed before matching.
    /// - `limit`: Maximum number of results.
    /// - `folder_id`: Optional folder restriction.
    /// - `language`: Optional canonical language restriction.
    /// - `options`: Case-sensitivity policy.
    /// - `filter`: A field scope to return metadata, or a filter with a custom
    ///   predicate, cancellation check and projection.
    ///
    /// # Returns
    /// Ranked projected rows that satisfy all filters, or no rows if canceled.
    ///
    /// # Errors
    /// Returns storage or metadata-deserialization errors. An unreadable
    /// canonical body is excluded from body matching.
    pub fn search_scoped_with_options<'a, T: 'a>(
        &self,
        query: &str,
        limit: usize,
        folder_id: Option<String>,
        language: Option<String>,
        options: SearchOptions,
        filter: impl Into<ScopedSearchFilter<'a, T>>,
    ) -> Result<Vec<T>, AppError> {
        let query = query.trim();
        if query.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let language_filter = normalize_language_filter(language.as_deref());
        let filter = filter.into();
        let scope = filter.scope;
        let metadata_only = matches!(scope, SearchScope::Title | SearchScope::Metadata);
        let read_txn = self.db.begin_read()?;
        let metas = read_txn.open_table(PASTES_META)?;
        let query = PreparedQuery::new(query, options.case_sensitive, scope);
        let pastes = if metadata_only {
            None
        } else {
            Some(read_txn.open_table(PASTES)?)
        };
        let mut results = Vec::new();
        for row in metas.iter()? {
            if (filter.canceled)() {
                return Ok(Vec::new());
            }
            let (key, value) = row?;
            let meta = deserialize_meta(value.value())?;
            if !meta_matches_filters(&meta, folder_id.as_deref(), language_filter.as_deref())
                || !(filter.predicate)(&meta)
            {
                continue;
            }
            let body = if let Some(pastes) = &pastes {
                let Some(value) = pastes.get(key.value())? else {
                    continue;
                };
                match deserialize_paste(value.value()) {
                    Ok(paste) => Some(paste.content),
                    Err(error) => {
                        tracing::warn!(paste_id = key.value(), %error, "Skipping unreadable search body");
                        None
                    }
                }
            } else {
                None
            };
            let body = body.as_deref();
            let literal_matches =
                |text: &str| contains_search(text, &query.literal, query.case_sensitive);
            let body_quality = || {
                let body = body?;
                if literal_matches(body) {
                    Some(MatchQuality::BodyLiteral)
                } else {
                    crate::text::find_body_variant_range(body, &query.literal, query.case_sensitive)
                        .map(|_| MatchQuality::BodyPhrase)
                }
            };
            let (quality, score) = match scope {
                SearchScope::Body => {
                    let Some(quality) = body_quality() else {
                        continue;
                    };
                    (quality, 1)
                }
                SearchScope::Title => (
                    MatchQuality::TitleLiteral,
                    i32::from(literal_matches(&meta.name)),
                ),
                SearchScope::Metadata | SearchScope::All => {
                    let body_quality = body_quality();
                    // A body hit must not be counted again as derived metadata.
                    // With sensitive matching, normalized body terms cannot add hits.
                    let include_derived = scope == SearchScope::Metadata
                        || (body_quality.is_none() && !query.case_sensitive);
                    let score = score_meta_match(&meta, &query, include_derived)
                        + i32::from(body_quality.is_some());
                    if score == 0 {
                        continue;
                    }
                    let quality = metadata_quality(&meta, &query)
                        .max(body_quality.unwrap_or(MatchQuality::Partial));
                    (quality, score)
                }
            };
            if score > 0 {
                push_ranked_top_k(
                    &mut results,
                    (quality, score, meta.updated_at),
                    limit,
                    || (filter.project)(meta, body),
                );
            }
        }
        results.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(results.into_iter().map(|(_, item)| item).collect())
    }
}
