//! Metadata list and full-content search command handlers for the GUI backend worker.

use super::{search_worker::SearchRequest, WorkerState};
use crate::backend::{CoreErrorSource, CoreEvent, PasteSummary, SidebarCollection};
use crate::text_search::search_match_ranges;
use localpaste_core::{
    models::paste::{PasteMeta, ScopedSearchFilter, SearchOptions, SearchScope},
    Database,
};
use std::sync::{
    atomic::{AtomicBool, AtomicU64, Ordering},
    Arc,
};
use std::time::{Duration, Instant};
use tracing::{error, info};

#[derive(Debug, Clone, PartialEq, Eq)]
struct ListCacheKey {
    folder_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SearchCacheKey {
    collection: SidebarCollection,
    query: String,
    limit: usize,
    folder_id: Option<String>,
    language: Option<String>,
    case_sensitive: bool,
    scope: SearchScope,
    include_match_excerpt: bool,
}

#[derive(Debug)]
struct CachedItems<K> {
    key: Option<K>,
    items: Option<Vec<PasteSummary>>,
    cached_at: Option<Instant>,
}

impl<K> Default for CachedItems<K> {
    fn default() -> Self {
        Self {
            key: None,
            items: None,
            cached_at: None,
        }
    }
}

impl<K: PartialEq> CachedItems<K> {
    fn is_populated(&self) -> bool {
        self.key.is_some() || self.items.is_some() || self.cached_at.is_some()
    }

    fn clear(&mut self) {
        self.key = None;
        self.items = None;
        self.cached_at = None;
    }

    fn fresh_items(&self, key: &K) -> Option<Vec<PasteSummary>> {
        if self.key.as_ref() != Some(key) {
            return None;
        }
        if self.cached_at?.elapsed() > QUERY_CACHE_MAX_AGE {
            return None;
        }
        self.items.clone()
    }

    fn store(&mut self, key: K, items: Vec<PasteSummary>) {
        self.key = Some(key);
        self.items = Some(items);
        self.cached_at = Some(Instant::now());
    }
}

#[derive(Clone, Debug, Default)]
/// Shared write generation and delivery settings for both query workers.
pub(super) struct QueryClock {
    generation: Arc<AtomicU64>,
    local_generation: Arc<AtomicU64>,
    tagged: Arc<AtomicBool>,
    repaint_context: Arc<std::sync::OnceLock<eframe::egui::Context>>,
}

impl QueryClock {
    /// Record the GUI to wake when a reply becomes available.
    pub(super) fn attach_repaint_context(&self, context: &eframe::egui::Context) {
        let _ = self.repaint_context.set(context.clone());
    }

    /// Request a frame once a query outcome is ready for the GUI.
    pub(super) fn wake_gui(&self) {
        if let Some(context) = self.repaint_context.get() {
            context.request_repaint();
        }
    }

    /// Enable generation-tagged replies for consumers that can reject stale data.
    ///
    /// # Returns
    /// The counter external API commits advance to invalidate query caches.
    pub(super) fn subscribe(&self) -> Arc<AtomicU64> {
        self.tagged.store(true, Ordering::Relaxed);
        Arc::clone(&self.generation)
    }

    /// Return the generation that future database reads should observe.
    ///
    /// # Returns
    /// The current generation counter.
    pub(super) fn current(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Return the generation used to protect GUI mutations from older replies.
    ///
    /// # Returns
    /// The current generation of local writes.
    pub(super) fn current_local(&self) -> u64 {
        self.local_generation.load(Ordering::Acquire)
    }

    fn advance(&self) {
        // Invalidate caches before exposing the new generation to tagged reads.
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.local_generation.fetch_add(1, Ordering::AcqRel);
    }

    /// Record the generation for a query outcome when tagging is enabled.
    ///
    /// # Arguments
    /// - `generation`: Local write generation captured before the read.
    /// - `event`: Completed list or search query outcome.
    ///
    /// # Returns
    /// The query event, wrapped for generation-aware consumers.
    pub(super) fn tag(&self, generation: u64, event: CoreEvent) -> CoreEvent {
        if self.tagged.load(Ordering::Relaxed) {
            CoreEvent::QueryAt {
                generation,
                event: Box::new(event),
            }
        } else {
            event
        }
    }
}

/// Read access, cache, and settings used by the background search worker.
pub(super) struct SearchState {
    db: Database,
    query_cache: QueryCache,
    perf_log_enabled: bool,
    search_case_sensitive: bool,
}

impl SearchState {
    /// Create independent search state against the shared database.
    ///
    /// # Arguments
    /// - `db`: Database handle for data reads.
    /// - `clock`: Shared cache invalidation and reply generation.
    /// - `perf_log_enabled`: Whether to record query timing.
    /// - `search_case_sensitive`: Search case policy.
    ///
    /// # Returns
    /// Empty search state for the new worker.
    pub(super) fn new(
        db: Database,
        clock: QueryClock,
        perf_log_enabled: bool,
        search_case_sensitive: bool,
    ) -> Self {
        Self {
            db,
            query_cache: QueryCache::new(clock),
            perf_log_enabled,
            search_case_sensitive,
        }
    }
}

#[derive(Debug, Default)]
/// Short-lived cache for list/search metadata queries in the backend worker.
pub(super) struct QueryCache {
    clock: QueryClock,
    generation: u64,
    list: CachedItems<ListCacheKey>,
    search: CachedItems<SearchCacheKey>,
    list_hits: u64,
    list_misses: u64,
    search_hits: u64,
    search_misses: u64,
    invalidations: u64,
}

impl QueryCache {
    /// Use the same cache generation as the other database workers.
    ///
    /// # Returns
    /// An empty cache.
    pub(super) fn new(clock: QueryClock) -> Self {
        Self {
            clock,
            ..Self::default()
        }
    }

    /// Invalidate both workers' cached queries after a write.
    pub(super) fn invalidate(&self) {
        self.clock.advance();
    }

    fn refresh_generation(&mut self) {
        let generation = self.clock.current();
        if generation != self.generation && (self.list.is_populated() || self.search.is_populated())
        {
            self.list.clear();
            self.search.clear();
            self.invalidations = self.invalidations.saturating_add(1);
        }
        self.generation = generation;
    }
}

// List/search cache entries intentionally expire quickly so out-of-band
// mutations (embedded API/CLI) become visible without requiring local invalidation.
const QUERY_CACHE_MAX_AGE: Duration = Duration::from_millis(500);

fn log_query_perf(
    enabled: bool,
    cache: &QueryCache,
    op: &str,
    cache_hit: bool,
    elapsed_ms: f64,
    items: usize,
) {
    if !enabled {
        return;
    }
    info!(
        target: "localpaste_gui::backend_perf",
        op = op,
        cache_hit = cache_hit,
        elapsed_ms = elapsed_ms,
        items = items,
        list_hits = cache.list_hits,
        list_misses = cache.list_misses,
        search_hits = cache.search_hits,
        search_misses = cache.search_misses,
        cache_invalidations = cache.invalidations,
        "backend list/search perf"
    );
}

fn fetch_search_items(
    state: &SearchState,
    key: &SearchCacheKey,
    canceled: &dyn Fn() -> bool,
) -> Result<Vec<PasteSummary>, localpaste_core::error::AppError> {
    let (today, week, recent) = crate::backend::collections::current_filter_cutoffs();
    let collection_filter = |meta: &PasteMeta| {
        key.collection == SidebarCollection::All
            || crate::backend::collections::matches_active_filters(
                &PasteSummary::from_meta(meta),
                &key.collection,
                None,
                today,
                week,
                recent,
            )
    };

    state.db.pastes.search_scoped_with_options(
        &key.query,
        key.limit,
        key.folder_id.clone(),
        key.language.clone(),
        SearchOptions {
            case_sensitive: key.case_sensitive,
        },
        ScopedSearchFilter {
            scope: key.scope,
            predicate: &collection_filter,
            canceled,
            project: &|meta, body| {
                let mut item = PasteSummary::from_meta(&meta);
                if key.include_match_excerpt {
                    item.match_excerpt = body.and_then(|content| {
                        body_match_excerpt(content, &key.query, key.case_sensitive)
                    });
                }
                item
            },
        },
    )
}

/// Logical search pathways supported by backend query handlers.
#[derive(PartialEq, Eq)]
pub(super) enum SearchRoute {
    Standard {
        collection: SidebarCollection,
        folder_id: Option<String>,
        language: Option<String>,
    },
    Palette,
}

/// Loads metadata for every paste, using cache when the key is still fresh.
///
/// # Arguments
/// - `state`: Worker state containing db/cache/event handles.
/// - `folder_id`: Optional folder filter.
pub(super) fn handle_list_pastes(state: &mut WorkerState, folder_id: Option<String>) {
    let started = Instant::now();
    let generation = state.query_cache.clock.current_local();
    state.query_cache.refresh_generation();
    let key = ListCacheKey {
        folder_id: folder_id.clone(),
    };
    let result = if let Some(items) = state.query_cache.list.fresh_items(&key) {
        state.query_cache.list_hits = state.query_cache.list_hits.saturating_add(1);
        Ok((items, true))
    } else {
        // Read metadata in recency order without loading bodies.
        state.query_cache.list_misses = state.query_cache.list_misses.saturating_add(1);
        state
            .db
            .pastes
            .list_meta(usize::MAX, folder_id)
            .map(|metas| {
                let items: Vec<_> = metas.iter().map(PasteSummary::from_meta).collect();
                state.query_cache.list.store(key, items.clone());
                (items, false)
            })
    };

    let event = match result {
        Ok((items, hit)) => {
            log_query_perf(
                state.perf_log_enabled,
                &state.query_cache,
                "list",
                hit,
                started.elapsed().as_secs_f64() * 1000.0,
                items.len(),
            );
            CoreEvent::PasteList { items }
        }
        Err(err) => {
            error!("backend list failed: {err}");
            CoreEvent::Error {
                source: CoreErrorSource::ListPastes,
                message: format!("List failed: {err}"),
            }
        }
    };
    let clock = &state.query_cache.clock;
    if state.evt_tx.send(clock.tag(generation, event)).is_ok() {
        clock.wake_gui();
    }
}

/// Runs a search against the cache or database and builds its outcome.
/// # Arguments
/// - `state`: Worker state containing read access and cached results.
/// - `request`: Search inputs and the surface receiving the outcome.
/// - `canceled`: Whether the search was canceled or invalidated by a local write.
/// # Returns
/// The result or error event, which the worker can discard if canceled.
pub(super) fn handle_search(
    state: &mut SearchState,
    request: &SearchRequest,
    canceled: &dyn Fn() -> bool,
) -> CoreEvent {
    let scope = request.scope;
    let query = request.query.clone();
    let (collection, folder_id, language, op) = match &request.route {
        SearchRoute::Standard {
            collection,
            folder_id,
            language,
        } => (
            collection.clone(),
            folder_id.clone(),
            language.clone(),
            "search",
        ),
        SearchRoute::Palette => (SidebarCollection::All, None, None, "palette_search"),
    };
    let key = SearchCacheKey {
        collection: collection.clone(),
        query: query.clone(),
        limit: request.limit,
        folder_id: folder_id.clone(),
        language: language.clone(),
        case_sensitive: state.search_case_sensitive,
        scope,
        include_match_excerpt: matches!(request.route, SearchRoute::Palette)
            && matches!(scope, SearchScope::All | SearchScope::Body),
    };

    state.query_cache.refresh_generation();
    let started = Instant::now();
    let result = if let Some(items) = state.query_cache.search.fresh_items(&key) {
        state.query_cache.search_hits = state.query_cache.search_hits.saturating_add(1);
        Ok((items, true))
    } else {
        state.query_cache.search_misses = state.query_cache.search_misses.saturating_add(1);
        let result = fetch_search_items(state, &key, canceled);
        if let Ok(items) = &result {
            if !canceled() {
                state.query_cache.search.store(key, items.clone());
            }
        }
        result.map(|items| (items, false))
    };
    let items = match result {
        Ok((items, hit)) => {
            if !canceled() {
                log_query_perf(
                    state.perf_log_enabled,
                    &state.query_cache,
                    op,
                    hit,
                    started.elapsed().as_secs_f64() * 1000.0,
                    items.len(),
                );
            }
            items
        }
        Err(err) => {
            error!("backend {op} failed: {err}");
            return match &request.route {
                SearchRoute::Standard { .. } => CoreEvent::SearchFailed {
                    collection,
                    scope,
                    query,
                    folder_id,
                    language,
                    message: format!("Search failed: {err}"),
                },
                SearchRoute::Palette => CoreEvent::PaletteSearchFailed {
                    query,
                    scope,
                    message: format!("Palette search failed: {err}"),
                },
            };
        }
    };

    match &request.route {
        SearchRoute::Standard { .. } => CoreEvent::SearchResults {
            collection,
            scope,
            query,
            folder_id,
            language,
            items,
        },
        SearchRoute::Palette => CoreEvent::PaletteSearchResults {
            query,
            scope,
            items,
        },
    }
}

const MATCH_EXCERPT_MAX_CHARS: usize = 160;
const MATCH_EXCERPT_CONTEXT_CHARS: usize = 48;
const MATCH_EXCERPT_MATCH_CHARS: usize =
    MATCH_EXCERPT_MAX_CHARS - 2 * MATCH_EXCERPT_CONTEXT_CHARS - 2;

/// Builds a compact, original-text excerpt around the first raw-body match.
///
/// The case policy mirrors canonical scoped search. The returned text is capped
/// by character count so slicing never splits a Unicode scalar value.
fn body_match_excerpt(content: &str, query: &str, case_sensitive: bool) -> Option<String> {
    let query = query.trim();
    let range = search_match_ranges(content, query, case_sensitive)
        .next()
        .or_else(|| {
            let query = if case_sensitive {
                std::borrow::Cow::Borrowed(query)
            } else {
                std::borrow::Cow::Owned(query.to_lowercase())
            };
            localpaste_core::text::find_body_variant_range(content, &query, case_sensitive)
        })?;
    let before = &content[..range.start];
    let matched = &content[range.clone()];
    let after = &content[range.end..];
    let prefix = take_last_chars(before, MATCH_EXCERPT_CONTEXT_CHARS);
    let match_text = take_first_chars(matched, MATCH_EXCERPT_MATCH_CHARS);
    let suffix = if match_text.len() == matched.len() {
        take_first_chars(after, MATCH_EXCERPT_CONTEXT_CHARS)
    } else {
        String::new()
    };
    let prefix_clipped = before
        .chars()
        .rev()
        .nth(MATCH_EXCERPT_CONTEXT_CHARS)
        .is_some();
    let match_clipped = match_text.len() < matched.len();
    let suffix_clipped = match_clipped || after.chars().nth(MATCH_EXCERPT_CONTEXT_CHARS).is_some();

    let mut excerpt = String::with_capacity(MATCH_EXCERPT_MAX_CHARS);
    if prefix_clipped {
        excerpt.push('…');
    }
    append_compact_text(&mut excerpt, prefix.as_str());
    append_compact_text(&mut excerpt, match_text.as_str());
    append_compact_text(&mut excerpt, suffix.as_str());
    if suffix_clipped {
        excerpt.push('…');
    }
    Some(excerpt)
}

/// Returns the final `max_chars` Unicode scalar values from `text`.
fn take_last_chars(text: &str, max_chars: usize) -> String {
    let mut chars: Vec<_> = text.chars().rev().take(max_chars).collect();
    chars.reverse();
    chars.into_iter().collect()
}

/// Returns the initial `max_chars` Unicode scalar values from `text`.
fn take_first_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

/// Appends text as one visual line while preserving its matching content.
fn append_compact_text(output: &mut String, text: &str) {
    let mut previous_was_whitespace = output.chars().last().is_some_and(char::is_whitespace);
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !previous_was_whitespace {
                output.push(' ');
                previous_was_whitespace = true;
            }
        } else {
            output.push(ch);
            previous_was_whitespace = false;
        }
    }
}

#[cfg(test)]
mod excerpt_tests {
    use super::{body_match_excerpt, search_match_ranges, MATCH_EXCERPT_MAX_CHARS};

    #[test]
    fn body_excerpt_preserves_unicode_case_and_compacts_newlines() {
        let excerpt = body_match_excerpt("before\nÉCOLE after", "école", false)
            .expect("Unicode case-insensitive match");
        assert!(excerpt.contains("ÉCOLE"));
        assert!(!excerpt.contains('\n'));
        assert_eq!(
            body_match_excerpt(
                "before\nLOSS\n\ton Validation after",
                "loss on validation",
                false
            )
            .as_deref(),
            Some("before LOSS on Validation after")
        );
        assert_eq!(
            search_match_ranges("before İ after", "i\u{307}", false).next(),
            Some(7..9)
        );
    }

    #[test]
    fn body_excerpt_keeps_ascii_matching_compatible_with_canonical_search() {
        assert!(body_match_excerpt("Kelvin", "kelvin", false).is_none());
        assert_eq!(
            body_match_excerpt("Cafe\u{301} sul", "café", false).as_deref(),
            Some("Cafe\u{301} sul")
        );
        assert!(body_match_excerpt("Needle", " ", false).is_none());
        assert_eq!(
            search_match_ranges("é NeEdLe needle", "needle", false).next(),
            Some(3..9)
        );
    }

    #[test]
    fn body_excerpt_is_bounded_while_retaining_the_match() {
        let content = format!("{}Needle{}", "a".repeat(400), "b".repeat(400));
        let excerpt =
            body_match_excerpt(content.as_str(), "needle", false).expect("case-insensitive match");
        assert!(excerpt.contains("Needle"));
        assert!(excerpt.chars().count() <= MATCH_EXCERPT_MAX_CHARS);
        assert!(excerpt.starts_with('…'));
        assert!(excerpt.ends_with('…'));
    }
}
