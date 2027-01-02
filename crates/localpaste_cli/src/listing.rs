//! List recent paste metadata or follow all API pages for exports.

use super::discovery::{api_url, request_error, Connection};
use super::output::format_summary_output;
use localpaste_core::constants::{
    MAX_PASTE_LIST_PAGE_SIZE, PASTE_LIST_NEXT_CURSOR_HEADER, PASTE_LIST_PAGINATION_HEADER,
    PASTE_LIST_PAGINATION_VERSION,
};
use serde_json::Value;
use std::collections::HashSet;
use std::time::Instant;

/// Fetch the requested list and format it with the usual metadata output shape.
///
/// # Arguments
/// - `connection`: Resolved client and endpoint.
/// - `limit`: Row limit for a single recent list.
/// - `all`: Whether to use full pages and follow every continuation cursor.
/// - `json`: Whether to return a JSON array.
/// - `timing`: Whether to print request timing.
///
/// # Returns
/// The complete formatted output for the requested list.
///
/// # Errors
/// Returns a request, cursor or response-format error. The caller prints output only on success.
pub(super) async fn list(
    connection: Connection,
    limit: u16,
    all: bool,
    json: bool,
    timing: bool,
) -> Result<String, String> {
    let limit = if all {
        MAX_PASTE_LIST_PAGE_SIZE
    } else {
        usize::from(limit)
    };
    let endpoint = api_url(&connection.server, &["api", "pastes", "meta"])?;
    let mut pastes = Vec::new();
    let mut cursor = None;
    let mut seen_cursors = HashSet::new();
    loop {
        let mut request = connection
            .client
            .get(endpoint.clone())
            .query(&[("limit", limit)]);
        if let Some(cursor) = cursor.as_deref() {
            request = request.query(&[("cursor", cursor)]);
        }
        let (response, request_elapsed) = connection.send(request).await?;

        let parse_start = Instant::now();
        if all {
            if response.headers().get(PASTE_LIST_PAGINATION_HEADER)
                != Some(&reqwest::header::HeaderValue::from_static(
                    PASTE_LIST_PAGINATION_VERSION,
                ))
            {
                return Err("Server does not confirm support for --all. Upgrade the server or use list --limit for a single page.".to_string());
            }
            cursor = response
                .headers()
                .get(PASTE_LIST_NEXT_CURSOR_HEADER)
                .map(|header| header.to_str().map(str::to_owned))
                .transpose()
                .map_err(|err| format!("Invalid list continuation cursor: {err}"))?;
        }
        let page: Vec<Value> = response.json().await.map_err(request_error)?;
        if let Some(cursor) = &cursor {
            if cursor.is_empty() || page.is_empty() || !seen_cursors.insert(cursor.clone()) {
                return Err("Server did not advance the list cursor.".to_string());
            }
        }
        pastes.extend(page);
        super::log_timing_parts(timing, "list", request_elapsed, parse_start.elapsed());
        if cursor.is_none() {
            return format_summary_output(&pastes, json);
        }
    }
}
