//! Paste HTTP handlers.

use super::deprecation::maybe_with_folder_deprecation_headers;
use super::normalize::normalize_optional_for_update;
use crate::{error::HttpError, models::paste::*, naming, AppError, AppState};
use axum::{
    body::Bytes,
    extract::{Path, Query, State},
    http::HeaderValue,
    response::Response,
    Json,
};
use localpaste_core::detection::auto_detect_language;
use localpaste_core::diff::{DiffRequest, DiffResponse, EqualResponse};
use localpaste_core::folder_ops::map_missing_folder_for_optional_request;
use localpaste_core::text::normalize_optional_nonempty;
use localpaste_core::validation::ensure_paste_content_size;

const RESPONSE_SHAPE_HEADER: &str = "x-localpaste-response-shape";
const META_RESPONSE_SHAPE: &str = "meta-only";

fn with_meta_only_response_shape(mut response: Response) -> Response {
    response.headers_mut().insert(
        RESPONSE_SHAPE_HEADER,
        HeaderValue::from_static(META_RESPONSE_SHAPE),
    );
    response
}

fn normalized_limit(limit: Option<usize>) -> usize {
    limit.unwrap_or(50).min(100)
}

fn normalize_folder_filter_for_query(folder_id: Option<String>) -> (Option<String>, bool) {
    let normalized = normalize_optional_nonempty(folder_id);
    let used = normalized.is_some();
    (normalized, used)
}

fn normalize_search_filters_for_query(
    query: &SearchQuery,
) -> (usize, Option<String>, Option<String>, bool) {
    let limit = normalized_limit(query.limit);
    let normalized_language = normalize_optional_nonempty(query.language.clone());
    let (normalized_folder_id, folder_filter_used) =
        normalize_folder_filter_for_query(query.folder_id.clone());
    (
        limit,
        normalized_folder_id,
        normalized_language,
        folder_filter_used,
    )
}

fn with_folder_metadata_response(response: Response, include_meta_shape_header: bool) -> Response {
    if include_meta_shape_header {
        with_meta_only_response_shape(response)
    } else {
        response
    }
}

/// Builds create-time language state from API payload semantics.
///
/// Contract:
/// - `language: Some(..)` always uses the explicit value.
/// - `language_is_manual: Some(false)` without `language` is an API opt-in to
///   start unresolved auto mode (`language = None`), deferring detection until a
///   later content edit.
/// - omitted `language_is_manual` follows default create behavior: detect now
///   and lock when detection resolves a concrete language. Content below the
///   auto-detection minimum stays unresolved until a later content edit.
fn build_paste_for_create(
    content: String,
    name: String,
    language: Option<String>,
    language_is_manual: Option<bool>,
) -> Paste {
    build_paste_for_create_with_detector(
        content,
        name,
        language,
        language_is_manual,
        auto_detect_language,
    )
}

fn build_paste_for_create_with_detector<F>(
    content: String,
    name: String,
    language: Option<String>,
    language_is_manual: Option<bool>,
    detect: F,
) -> Paste
where
    F: FnOnce(&str) -> Option<String>,
{
    if let Some(language) = language {
        return Paste::new_with_language(
            content,
            name,
            Some(language),
            language_is_manual.unwrap_or(true),
        );
    }

    if language_is_manual == Some(false) {
        // API-only explicit auto mode intentionally starts unresolved and defers
        // detector work until a later content edit.
        return Paste::new_with_language(content, name, None, false);
    }

    let detected = detect(content.as_str());
    let mut inferred =
        Paste::new_with_language(content, name, detected.clone(), detected.is_some());
    if let Some(is_manual) = language_is_manual {
        inferred.language_is_manual = is_manual;
    }
    inferred
}

fn list_meta_response(
    state: &AppState,
    query: ListQuery,
    route_hint: &'static str,
    include_meta_shape_header: bool,
) -> Result<Response, HttpError> {
    let limit = normalized_limit(query.limit);
    let (normalized_folder_id, folder_filter_used) =
        normalize_folder_filter_for_query(query.folder_id);
    let items = state.db.pastes.list_meta(limit, normalized_folder_id)?;
    let response =
        maybe_with_folder_deprecation_headers(Json(items), folder_filter_used, route_hint);
    Ok(with_folder_metadata_response(
        response,
        include_meta_shape_header,
    ))
}

#[derive(Clone, Copy)]
enum SearchMode {
    Canonical,
    MetaOnly,
}

fn search_meta_response(
    state: &AppState,
    query: SearchQuery,
    mode: SearchMode,
    route_hint: &'static str,
    include_meta_shape_header: bool,
) -> Result<Response, HttpError> {
    let (limit, normalized_folder_id, normalized_language, folder_filter_used) =
        normalize_search_filters_for_query(&query);
    let options = SearchOptions {
        case_sensitive: query
            .case_sensitive
            .unwrap_or(state.config.search_case_sensitive),
    };
    let items = match mode {
        SearchMode::Canonical => {
            // Preserve content-match semantics from canonical search while returning
            // metadata rows to avoid large full-content responses.
            state.db.pastes.search_with_options(
                &query.q,
                limit,
                normalized_folder_id,
                normalized_language,
                options,
            )?
        }
        SearchMode::MetaOnly => state.db.pastes.search_meta_with_options(
            &query.q,
            limit,
            normalized_folder_id,
            normalized_language,
            options,
        )?,
    };
    let response =
        maybe_with_folder_deprecation_headers(Json(items), folder_filter_used, route_hint);
    Ok(with_folder_metadata_response(
        response,
        include_meta_shape_header,
    ))
}

fn compare_pastes_json<T, F>(
    state: &AppState,
    req: DiffRequest,
    compare: F,
) -> Result<Json<T>, HttpError>
where
    F: FnOnce(&localpaste_core::Database, &DiffRequest) -> Result<Option<T>, AppError>,
{
    let response = compare(state.db.as_ref(), &req)?.ok_or(AppError::NotFound)?;
    Ok(Json(response))
}

/// Create a new paste.
///
/// # Arguments
/// - `state`: Application state.
/// - `req`: Paste creation payload.
///
/// # Returns
/// The created paste as JSON.
///
/// # Errors
/// Returns an error if validation or persistence fails.
pub async fn create_paste(
    State(state): State<AppState>,
    Json(req): Json<CreatePasteRequest>,
) -> Result<Response, HttpError> {
    let folder_field_used = req.folder_id.is_some();
    let CreatePasteRequest {
        content,
        language,
        language_is_manual,
        folder_id,
        tags,
        name,
    } = req;
    let normalized_folder_id = normalize_optional_nonempty(folder_id);

    ensure_paste_content_size(&content, state.config.max_paste_size)?;

    let name = name.unwrap_or_else(naming::generate_name);
    let mut paste = build_paste_for_create(content, name, language, language_is_manual);

    if let Some(ref folder_id) = normalized_folder_id {
        paste.folder_id = Some(folder_id.clone());
    }

    if let Some(tags) = tags {
        paste.tags = tags;
    }

    // Use transaction-like operation for atomic folder count update
    if let Some(ref folder_id) = paste.folder_id {
        crate::db::TransactionOps::create_paste_with_folder(&state.db, &paste, folder_id).map_err(
            |err| map_missing_folder_for_optional_request(err, Some(folder_id.as_str()), "Folder"),
        )?;
    } else {
        state.db.pastes.create(&paste)?;
    }

    state.notify_api_mutation();
    Ok(maybe_with_folder_deprecation_headers(
        Json(paste),
        folder_field_used,
        "POST /api/paste with folder_id",
    ))
}

/// Fetch a paste by id.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Paste identifier from the path.
///
/// # Returns
/// The paste as JSON.
///
/// # Errors
/// Returns an error if the paste does not exist or lookup fails.
pub async fn get_paste(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Paste>, HttpError> {
    state
        .db
        .pastes
        .get(&id)?
        .map(Json)
        .ok_or_else(|| AppError::NotFound.into())
}

/// List historical versions for a paste.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Paste identifier from the path.
/// - `query`: Optional limit query parameter.
///
/// # Returns
/// Version metadata rows (newest first) as JSON.
///
/// # Errors
/// Returns an error if the paste does not exist or lookup fails.
pub async fn list_paste_versions(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(query): Query<VersionListQuery>,
) -> Result<Json<Vec<VersionMeta>>, HttpError> {
    let items = state
        .db
        .pastes
        .list_versions(id.as_str(), query.limit)?
        .ok_or(AppError::NotFound)?;
    Ok(Json(items))
}

/// Fetch a single historical version snapshot for a paste.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Paste identifier from the path.
/// - `version_id_ms`: Version id from the path.
///
/// # Returns
/// Version snapshot as JSON.
///
/// # Errors
/// Returns an error if paste/version does not exist or lookup fails.
pub async fn get_paste_version(
    State(state): State<AppState>,
    Path((id, version_id_ms)): Path<(String, u64)>,
) -> Result<Json<VersionSnapshot>, HttpError> {
    let snapshot = state
        .db
        .pastes
        .get_version(id.as_str(), version_id_ms)?
        .ok_or(AppError::NotFound)?;
    Ok(Json(snapshot))
}

/// Restore a snapshot and archive the outgoing head under normal retention.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Paste identifier from the path.
/// - `version_id_ms`: Target version id from the path.
///
/// # Returns
/// Updated canonical paste row as JSON.
///
/// # Errors
/// Returns an error if paste/version does not exist, is locked, or restore fails.
pub async fn restore_paste_version(
    State(state): State<AppState>,
    Path((id, version_id_ms)): Path<(String, u64)>,
) -> Result<Json<Paste>, HttpError> {
    with_version_mutation(&state, &id, || {
        state
            .db
            .pastes
            .restore_version(&id, version_id_ms, state.config.max_paste_size, None)
    })
}

/// Apply either history operation under the same edit lock as other API writes.
fn with_version_mutation(
    state: &AppState,
    id: &str,
    apply: impl FnOnce() -> Result<Option<Paste>, AppError>,
) -> Result<Json<Paste>, HttpError> {
    let paste = {
        let _mutation_guard = crate::locks::acquire_paste_mutation_guard(
            state.locks.as_ref(),
            id,
            "Paste is currently open for editing.",
            None,
        )?;
        apply()?.ok_or(AppError::NotFound)?
    };
    state.notify_api_mutation();
    Ok(Json(paste))
}

/// Preview the snapshot removal count for a hard reset.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Paste identifier from the path.
/// - `version_id_ms`: Target version id from the path.
///
/// # Returns
/// A JSON object containing the current `snapshots_to_remove` count.
///
/// # Errors
/// Returns an error if the paste or version is missing, the snapshot exceeds the
/// current size limit, or storage fails.
pub async fn preview_reset_hard_paste_version(
    State(state): State<AppState>,
    Path((id, version_id_ms)): Path<(String, u64)>,
) -> Result<Json<serde_json::Value>, HttpError> {
    let count = state
        .db
        .pastes
        .preview_hard_reset(&id, version_id_ms, state.config.max_paste_size)?
        .ok_or(AppError::NotFound)?;
    Ok(Json(serde_json::json!({ "snapshots_to_remove": count })))
}

/// Reset current paste content to a historical version and prune newer versions.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Paste identifier from the path.
/// - `version_id_ms`: Target version id from the path.
///
/// # Returns
/// Updated canonical paste row as JSON.
///
/// # Errors
/// Returns an error if paste/version does not exist, is locked, or reset fails.
pub async fn reset_hard_paste_version(
    State(state): State<AppState>,
    Path((id, version_id_ms)): Path<(String, u64)>,
) -> Result<Json<Paste>, HttpError> {
    with_version_mutation(&state, &id, || {
        state
            .db
            .pastes
            .reset_hard_to_version(&id, version_id_ms, state.config.max_paste_size)
    })
}

/// Duplicate a historical version into a new paste.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Source paste identifier.
/// - `version_id_ms`: Source version id.
/// - `body`: Empty or a JSON object with an optional naming override.
///
/// # Returns
/// Newly created paste as JSON.
///
/// # Errors
/// Returns an error for an invalid body, a missing paste or version, or a failed write.
pub async fn duplicate_paste_version(
    State(state): State<AppState>,
    Path((id, version_id_ms)): Path<(String, u64)>,
    body: Bytes,
) -> Result<Json<Paste>, HttpError> {
    // Option<Json<_>> also treats a rejected payload as an absent body.
    let name = if body.is_empty() {
        None
    } else {
        serde_json::from_slice::<DuplicateVersionRequest>(&body)
            .map_err(|err| AppError::BadRequest(format!("Invalid duplicate request: {err}")))?
            .name
    };
    let paste = state
        .db
        .pastes
        .duplicate_from_version(
            id.as_str(),
            version_id_ms,
            state.config.max_paste_size,
            name,
        )?
        .ok_or(AppError::NotFound)?;
    state.notify_api_mutation();
    Ok(Json(paste))
}

/// Compute a line-based diff between two paste references.
///
/// # Arguments
/// - `state`: Application state.
/// - `req`: Diff request payload containing left/right refs.
///
/// # Returns
/// Diff response as JSON.
///
/// # Errors
/// Returns an error when either reference cannot be resolved or diffing fails.
pub async fn diff_pastes(
    State(state): State<AppState>,
    Json(req): Json<DiffRequest>,
) -> Result<Json<DiffResponse>, HttpError> {
    compare_pastes_json(&state, req, |db, request| db.pastes.diff(request))
}

/// Compare two paste references for equality without building a diff payload.
///
/// # Arguments
/// - `state`: Application state.
/// - `req`: Equality request payload containing left/right refs.
///
/// # Returns
/// Equality response as JSON.
///
/// # Errors
/// Returns an error when either reference cannot be resolved or comparison fails.
pub async fn equal_pastes(
    State(state): State<AppState>,
    Json(req): Json<DiffRequest>,
) -> Result<Json<EqualResponse>, HttpError> {
    compare_pastes_json(&state, req, |db, request| db.pastes.equal(request))
}

/// Update an existing paste.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Paste identifier from the path.
/// - `req`: Paste update payload.
///
/// # Returns
/// Updated paste as JSON.
///
/// # Errors
/// Returns an error if validation or persistence fails.
pub async fn update_paste(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(mut req): Json<UpdatePasteRequest>,
) -> Result<Response, HttpError> {
    let folder_field_used = req.folder_id.is_some();
    req.folder_id = normalize_optional_for_update(req.folder_id);

    if let Some(ref content) = req.content {
        ensure_paste_content_size(content, state.config.max_paste_size)?;
    }

    let updated = if req.folder_id.is_some() {
        let (folder_guard, _mutation_guard) = crate::locks::acquire_folder_scoped_mutation_guards(
            state.db.as_ref(),
            state.locks.as_ref(),
            &id,
            "Paste is currently open for editing.",
            None,
        )?;
        let new_folder_id =
            req.folder_id
                .clone()
                .and_then(|f| if f.is_empty() { None } else { Some(f) });

        crate::db::TransactionOps::move_paste_between_folders_locked(
            &state.db,
            &folder_guard,
            &id,
            new_folder_id.as_deref(),
            req,
        )
        .map_err(|err| {
            map_missing_folder_for_optional_request(err, new_folder_id.as_deref(), "Folder")
        })?
        .ok_or(AppError::NotFound)?
    } else {
        let _mutation_guard = crate::locks::acquire_paste_mutation_guard(
            state.locks.as_ref(),
            &id,
            "Paste is currently open for editing.",
            None,
        )?;
        state
            .db
            .pastes
            .update(&id, req)?
            .ok_or(AppError::NotFound)?
    };

    state.notify_api_mutation();
    Ok(maybe_with_folder_deprecation_headers(
        Json(updated),
        folder_field_used,
        "PUT /api/paste/:id with folder_id",
    ))
}

/// Delete a paste by id.
///
/// # Arguments
/// - `state`: Application state.
/// - `id`: Paste identifier from the path.
///
/// # Returns
/// Success marker as JSON.
///
/// # Errors
/// Returns an error if deletion fails.
pub async fn delete_paste(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, HttpError> {
    let deleted = {
        let (folder_guard, _mutation_guard) = crate::locks::acquire_folder_scoped_mutation_guards(
            state.db.as_ref(),
            state.locks.as_ref(),
            &id,
            "Paste is currently open for editing.",
            None,
        )?;
        crate::db::TransactionOps::delete_paste_with_folder_locked(&state.db, &folder_guard, &id)?
    };

    if deleted {
        state.notify_api_mutation();
        Ok(Json(serde_json::json!({ "success": true })))
    } else {
        Err(AppError::NotFound.into())
    }
}

/// List pastes with optional filters.
///
/// # Arguments
/// - `state`: Application state.
/// - `query`: List query parameters.
///
/// # Returns
/// Metadata rows as JSON.
///
/// # Errors
/// Returns an error if listing fails.
pub async fn list_pastes(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Response, HttpError> {
    // This route intentionally returns metadata only to cap payload size.
    list_meta_response(&state, query, "GET /api/pastes?folder_id=...", true)
}

/// List paste metadata with optional filters.
///
/// # Arguments
/// - `state`: Application state.
/// - `query`: List query parameters.
///
/// # Returns
/// Metadata rows as JSON.
///
/// # Errors
/// Returns an error if listing fails.
pub async fn list_pastes_meta(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Response, HttpError> {
    list_meta_response(&state, query, "GET /api/pastes/meta?folder_id=...", false)
}

/// Search pastes by query.
///
/// # Arguments
/// - `state`: Application state.
/// - `query`: Search query parameters.
///
/// # Returns
/// Matching metadata rows as JSON.
///
/// # Errors
/// Returns an error if search fails.
pub async fn search_pastes(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Response, HttpError> {
    search_meta_response(
        &state,
        query,
        SearchMode::Canonical,
        "GET /api/search?folder_id=...",
        true,
    )
}

/// Search paste metadata by query.
///
/// Metadata search matches name/tags/language and does not scan content.
///
/// # Arguments
/// - `state`: Application state.
/// - `query`: Search query parameters.
///
/// # Returns
/// Matching metadata rows as JSON.
///
/// # Errors
/// Returns an error if search fails.
pub async fn search_pastes_meta(
    State(state): State<AppState>,
    Query(query): Query<SearchQuery>,
) -> Result<Response, HttpError> {
    search_meta_response(
        &state,
        query,
        SearchMode::MetaOnly,
        "GET /api/search/meta?folder_id=...",
        false,
    )
}

#[cfg(test)]
mod tests {
    use super::build_paste_for_create_with_detector;
    use crate::{db::TransactionOps, AppState, Config, Database};
    use localpaste_core::models::{folder::Folder, paste::Paste};
    use std::sync::mpsc;
    use std::thread;
    use std::time::{Duration, Instant};
    use tempfile::TempDir;

    fn setup_state_with_foldered_paste() -> (TempDir, AppState, String) {
        let temp_dir = TempDir::new().expect("temp dir");
        let db_path = temp_dir.path().join("db");
        let db = Database::new(db_path.to_str().expect("db path")).expect("open db");

        let folder = Folder::new("folder".to_string());
        let folder_id = folder.id.clone();
        db.folders.create(&folder).expect("create folder");

        let mut paste = Paste::new("content".to_string(), "name".to_string());
        paste.folder_id = Some(folder_id.clone());
        let paste_id = paste.id.clone();
        TransactionOps::create_paste_with_folder(&db, &paste, &folder_id).expect("create paste");

        let state = AppState::new(
            Config {
                db_path: db_path.to_string_lossy().to_string(),
                port: 3055,
                max_paste_size: 1024 * 1024,
                auto_save_interval: 500,
                auto_backup: false,
                search_case_sensitive: false,
            },
            db,
        );
        (temp_dir, state, paste_id)
    }

    #[test]
    fn folder_scoped_mutation_waits_for_folder_lock_before_marking_mutating() {
        let (_temp_dir, state, paste_id) = setup_state_with_foldered_paste();
        let held_folder_guard =
            TransactionOps::acquire_folder_txn_guard(state.db.as_ref()).expect("hold folder lock");

        let worker_state = state.clone();
        let worker_paste_id = paste_id.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            started_tx.send(()).expect("started signal");
            let guards = crate::locks::acquire_folder_scoped_mutation_guards(
                worker_state.db.as_ref(),
                worker_state.locks.as_ref(),
                worker_paste_id.as_str(),
                "Paste is currently open for editing.",
                None,
            );
            guards.map(|_| ()).map_err(|err| format!("{:?}", err))
        });

        started_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("worker should start");
        thread::sleep(Duration::from_millis(50));

        let deadline = Instant::now() + Duration::from_millis(500);
        while Instant::now() < deadline {
            let guard = state
                .locks
                .begin_batch_mutation([paste_id.as_str()])
                .expect(
                    "folder delete should reserve affected ids while mutation waits on folder lock",
                );
            drop(guard);
            thread::sleep(Duration::from_millis(5));
        }

        drop(held_folder_guard);
        let worker_result = worker.join().expect("join worker");
        assert!(
            worker_result.is_ok(),
            "folder-scoped mutation guard acquisition should eventually succeed: {:?}",
            worker_result
        );
    }

    #[test]
    fn explicit_auto_mode_create_skips_initial_detection() {
        let paste = build_paste_for_create_with_detector(
            "fn main() { println!(\"hello\"); }".to_string(),
            "auto".to_string(),
            None,
            Some(false),
            |_content| panic!("detector must not run for explicit auto-mode create"),
        );

        assert!(paste.language.is_none());
        assert!(!paste.language_is_manual);
    }
}
