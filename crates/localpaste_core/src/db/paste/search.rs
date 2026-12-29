//! Scoped search over canonical bodies or the metadata projection.

use super::helpers::{
    contains_search, meta_matches_filters, push_ranked_top_k, score_meta_match, PreparedQuery,
};
use super::*;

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
    /// Returns storage or row-deserialization errors.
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
                Some(deserialize_paste(value.value())?.content)
            } else {
                None
            };
            let body = body.as_deref();
            let literal_matches =
                |text: &str| contains_search(text, &query.literal, query.case_sensitive);
            let score = match scope {
                SearchScope::Body => i32::from(body.is_some_and(literal_matches)),
                SearchScope::Title => i32::from(literal_matches(&meta.name)) * 12,
                SearchScope::Metadata => score_meta_match(&meta, &query, true),
                SearchScope::All => {
                    let content_matches = body.is_some_and(literal_matches);
                    // A literal body hit must not be counted again as derived metadata.
                    // With sensitive matching, normalized body terms cannot add hits.
                    let include_derived = !content_matches && !query.case_sensitive;
                    score_meta_match(&meta, &query, include_derived).saturating_mul(10)
                        + i32::from(content_matches)
                }
            };
            if score > 0 {
                push_ranked_top_k(&mut results, (score, meta.updated_at), limit, || {
                    (filter.project)(meta, body)
                });
            }
        }
        results.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        Ok(results.into_iter().map(|(_, _, item)| item).collect())
    }
}
