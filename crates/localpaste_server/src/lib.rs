//! HTTP server wiring for LocalPaste (API, handlers, and shared state).

/// Embedded server helper for GUI integration.
pub mod embedded;
/// HTTP error mapping for API handlers.
pub mod error;
/// HTTP handlers for paste and folder endpoints.
pub mod handlers;
/// In-memory paste locks shared between GUI and API handlers.
pub mod locks;
mod serve;

pub use embedded::EmbeddedServer;
pub use localpaste_core::{config, db, models, naming, AppError, Config, Database, DEFAULT_PORT};
pub use locks::{LockOwnerId, PasteLockError, PasteLockManager, PasteMutationGuard};

use axum::{
    extract::DefaultBodyLimit,
    http::{header, HeaderName, HeaderValue},
    routing::{delete, get, post, put},
    Router,
};
use localpaste_core::constants::{PASTE_LIST_NEXT_CURSOR_HEADER, PASTE_LIST_PAGINATION_HEADER};
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::{
    compression::CompressionLayer,
    cors::{AllowOrigin, CorsLayer},
    set_header::SetResponseHeaderLayer,
    trace::TraceLayer,
};

const JSON_BODY_OVERHEAD_BYTES: usize = 16 * 1024;
const JSON_STRING_ESCAPE_EXPANSION_FACTOR: usize = 6;
const MAX_JSON_REQUEST_BODY_BYTES: usize = 256 * 1024 * 1024;
const CSP_HEADER_VALUE: &str = "default-src 'self'; script-src 'self' 'unsafe-inline'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'self'; form-action 'self'";
const X_CONTENT_TYPE_OPTIONS_NOSNIFF: &str = "nosniff";
const X_FRAME_OPTIONS_DENY: &str = "DENY";

fn uncapped_request_body_limit(max_paste_size: usize) -> usize {
    max_paste_size
        // Worst-case JSON string expansion is \u00XX (6 bytes) per decoded byte.
        .saturating_mul(JSON_STRING_ESCAPE_EXPANSION_FACTOR)
        .saturating_add(JSON_BODY_OVERHEAD_BYTES)
}

fn request_body_limit(max_paste_size: usize) -> usize {
    uncapped_request_body_limit(max_paste_size).min(MAX_JSON_REQUEST_BODY_BYTES)
}

fn loopback_origin_port(origin: &HeaderValue) -> Option<u16> {
    let uri = origin.to_str().ok()?.parse::<axum::http::Uri>().ok()?;
    let default_port = match uri.scheme_str()? {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    if !localpaste_core::text::is_loopback_host(uri.host()?) {
        return None;
    }
    Some(uri.port_u16().unwrap_or(default_port))
}

/// Shared state passed to HTTP handlers.
#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Database>,
    pub config: Arc<Config>,
    pub locks: Arc<PasteLockManager>,
    api_mutation_callback: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl AppState {
    /// Construct shared application state.
    ///
    /// # Arguments
    /// - `config`: Loaded configuration.
    /// - `db`: Open database handle.
    ///
    /// # Returns
    /// A new [`AppState`].
    pub fn new(config: Config, db: Database) -> Self {
        let locks = Arc::new(PasteLockManager::default());
        Self::with_locks(config, db, locks)
    }

    /// Construct shared application state with a pre-configured lock manager.
    ///
    /// # Arguments
    /// - `config`: Loaded configuration.
    /// - `db`: Open database handle.
    /// - `locks`: Shared paste lock manager.
    ///
    /// # Returns
    /// A new [`AppState`] wired to the provided lock manager.
    pub fn with_locks(config: Config, db: Database, locks: Arc<PasteLockManager>) -> Self {
        Self {
            db: Arc::new(db),
            config: Arc::new(config),
            locks,
            api_mutation_callback: None,
        }
    }

    fn notify_api_mutation(&self) {
        if let Some(notify) = &self.api_mutation_callback {
            notify();
        }
    }
}

/// A rejected listener override and the loopback address available to the embedded server.
#[derive(Debug)]
pub struct BindError {
    reason: String,
    fallback: SocketAddr,
}

impl std::fmt::Display for BindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.reason)
    }
}

impl std::error::Error for BindError {}

/// # Arguments
/// - `port` is the loopback port when `BIND` is unset.
/// - `allow_public_access` permits an explicit non-loopback address.
///
/// # Returns
/// The requested listener address, defaulting to loopback on the configured port.
///
/// # Errors
/// Rejects malformed overrides and public addresses without explicit opt-in.
pub fn resolve_bind_address(port: u16, allow_public_access: bool) -> Result<SocketAddr, BindError> {
    let default = SocketAddr::from(([127, 0, 0, 1], port));
    let invalid = |reason| BindError {
        reason,
        fallback: default,
    };
    let raw = match std::env::var("BIND") {
        Ok(raw) => raw,
        Err(std::env::VarError::NotPresent) => return Ok(default),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(invalid("BIND must be valid Unicode".into()))
        }
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(invalid("BIND is set but empty".into()));
    }
    let requested: SocketAddr = trimmed
        .parse()
        .map_err(|err| invalid(format!("Invalid BIND='{raw}': {err}")))?;
    if !allow_public_access && !requested.ip().is_loopback() {
        return Err(BindError {
            reason: format!(
                "BIND='{raw}' requires ALLOW_PUBLIC_ACCESS=1 for non-loopback addresses"
            ),
            fallback: SocketAddr::from(([127, 0, 0, 1], requested.port())),
        });
    }
    Ok(requested)
}

fn create_app_with_cors(state: AppState, allow_public_access: bool, listener_port: u16) -> Router {
    let uncapped_body_limit = uncapped_request_body_limit(state.config.max_paste_size);
    let body_limit = request_body_limit(state.config.max_paste_size);
    if body_limit < uncapped_body_limit {
        tracing::warn!(
            configured_max_paste_size = state.config.max_paste_size,
            body_limit_bytes = body_limit,
            uncapped_limit_bytes = uncapped_body_limit,
            hard_limit_bytes = MAX_JSON_REQUEST_BODY_BYTES,
            "Configured max_paste_size implies an excessive transport body limit; applying safety cap",
        );
    }

    // Configure CORS - optionally allow public access
    let cors = if allow_public_access {
        CorsLayer::new()
            .allow_origin(tower_http::cors::Any)
            .allow_methods([
                axum::http::Method::GET,
                axum::http::Method::POST,
                axum::http::Method::PUT,
                axum::http::Method::DELETE,
            ])
            .allow_headers(tower_http::cors::Any)
    } else {
        CorsLayer::new()
            .allow_origin(AllowOrigin::predicate(move |origin, _| {
                loopback_origin_port(origin) == Some(listener_port)
            }))
            .allow_methods([
                axum::http::Method::GET,
                axum::http::Method::POST,
                axum::http::Method::PUT,
                axum::http::Method::DELETE,
            ])
            .allow_headers([header::CONTENT_TYPE, header::ACCEPT])
    };

    Router::new()
        // API routes
        .route("/api/paste", post(handlers::paste::create_paste))
        .route("/api/paste/:id", get(handlers::paste::get_paste))
        .route("/api/paste/:id", put(handlers::paste::update_paste))
        .route("/api/paste/:id", delete(handlers::paste::delete_paste))
        .route(
            "/api/paste/:id/versions",
            get(handlers::paste::list_paste_versions),
        )
        .route(
            "/api/paste/:id/versions/:version_id_ms",
            get(handlers::paste::get_paste_version),
        )
        .route(
            "/api/paste/:id/versions/:version_id_ms/restore",
            post(handlers::paste::restore_paste_version),
        )
        .route(
            "/api/paste/:id/versions/:version_id_ms/reset-hard",
            get(handlers::paste::preview_reset_hard_paste_version)
                .post(handlers::paste::reset_hard_paste_version),
        )
        .route(
            "/api/paste/:id/versions/:version_id_ms/duplicate",
            post(handlers::paste::duplicate_paste_version),
        )
        .route("/api/pastes", get(handlers::paste::list_pastes))
        .route("/api/pastes/meta", get(handlers::paste::list_pastes_meta))
        .route("/api/search", get(handlers::paste::search_pastes))
        .route("/api/search/meta", get(handlers::paste::search_pastes_meta))
        .route("/api/diff", post(handlers::paste::diff_pastes))
        .route("/api/equal", post(handlers::paste::equal_pastes))
        .route("/api/folder", post(handlers::folder::create_folder))
        .route("/api/folder/:id", put(handlers::folder::update_folder))
        .route("/api/folder/:id", delete(handlers::folder::delete_folder))
        .route("/api/folders", get(handlers::folder::list_folders))
        // Note: Static files are not included in the library version
        // Main.rs handles static files with RustEmbed
        // Apply state
        .with_state(state.clone())
        // Apply middleware
        .layer(
            tower::ServiceBuilder::new()
                // Body limit allows for worst-case JSON escaping. Decoded content bytes
                // are validated separately in handlers against `max_paste_size`.
                .layer(DefaultBodyLimit::max(body_limit))
                .layer(TraceLayer::new_for_http())
                .layer(CompressionLayer::new())
                .layer(cors.expose_headers([
                    HeaderName::from_static(PASTE_LIST_NEXT_CURSOR_HEADER),
                    HeaderName::from_static(PASTE_LIST_PAGINATION_HEADER),
                ]))
                .layer(SetResponseHeaderLayer::overriding(
                    header::CONTENT_SECURITY_POLICY,
                    HeaderValue::from_static(CSP_HEADER_VALUE),
                ))
                .layer(SetResponseHeaderLayer::overriding(
                    header::X_CONTENT_TYPE_OPTIONS,
                    HeaderValue::from_static(X_CONTENT_TYPE_OPTIONS_NOSNIFF),
                ))
                .layer(SetResponseHeaderLayer::overriding(
                    header::X_FRAME_OPTIONS,
                    HeaderValue::from_static(X_FRAME_OPTIONS_DENY),
                ))
                .layer(SetResponseHeaderLayer::overriding(
                    HeaderName::from_static(localpaste_core::LOCALPASTE_SERVER_HEADER),
                    HeaderValue::from_static(localpaste_core::LOCALPASTE_SERVER_VALUE),
                )),
        )
}

/// Run the Axum server with a bounded graceful shutdown for HTTP connections.
///
/// # Arguments
/// - `listener`: Bound TCP listener for the server.
/// - `state`: Shared application state.
/// - `allow_public_access`: Whether to allow cross-origin requests from any origin.
/// - `shutdown_signal`: Future that resolves when shutdown should start.
///
/// # Returns
/// `Ok(())` when the server exits cleanly.
///
/// # Errors
/// Listener accept errors are logged and retried internally.
pub async fn serve_router(
    listener: tokio::net::TcpListener,
    state: AppState,
    allow_public_access: bool,
    shutdown_signal: impl Future<Output = ()> + Send + 'static,
) -> Result<(), std::io::Error> {
    let listener_port = listener
        .local_addr()
        .map(|addr| addr.port())
        .unwrap_or(state.config.port);
    let app = create_app_with_cors(state, allow_public_access, listener_port);
    serve::serve(listener, app, shutdown_signal).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::loopback_origin_port;
    use super::request_body_limit;
    use super::resolve_bind_address;
    use super::JSON_BODY_OVERHEAD_BYTES;
    use super::JSON_STRING_ESCAPE_EXPANSION_FACTOR;
    use super::MAX_JSON_REQUEST_BODY_BYTES;
    use axum::http::HeaderValue;
    use localpaste_core::env::{env_lock, EnvGuard};
    use std::net::SocketAddr;

    #[test]
    fn request_body_limit_accounts_for_json_escape_worst_case() {
        let max_paste_size = 128usize;
        let expected = max_paste_size
            .saturating_mul(JSON_STRING_ESCAPE_EXPANSION_FACTOR)
            .saturating_add(JSON_BODY_OVERHEAD_BYTES);
        assert_eq!(request_body_limit(max_paste_size), expected);
    }

    #[test]
    fn request_body_limit_applies_safety_cap() {
        assert_eq!(request_body_limit(usize::MAX), MAX_JSON_REQUEST_BODY_BYTES);
    }

    #[test]
    fn loopback_origin_detection_matrix_covers_valid_loopback_and_rejections() {
        let cases = [
            ("http://localhost:3000", true),
            ("http://127.0.0.2:3000", true),
            ("http://[::1]:3000", true),
            ("http://example.com:3000", false),
            ("null", false),
            ("not-a-uri", false),
        ];

        for (origin, expected) in cases {
            assert_eq!(
                loopback_origin_port(&HeaderValue::from_static(origin)).is_some(),
                expected,
                "origin: {}",
                origin
            );
        }
    }

    #[test]
    fn strict_loopback_origin_requires_listener_port_match() {
        let listener_port = 3055;
        let cases = [
            ("http://localhost:3055", true),
            ("http://127.0.0.1:3055", true),
            ("http://[::1]:3055", true),
            ("http://localhost:3000", false),
            ("http://127.0.0.1:3000", false),
            ("https://localhost:3055", true),
            ("https://localhost", false),
            ("http://localhost", false),
            ("http://example.com:3055", false),
            ("null", false),
        ];

        for (origin, expected) in cases {
            assert_eq!(
                loopback_origin_port(&HeaderValue::from_static(origin)) == Some(listener_port),
                expected,
                "origin: {}",
                origin
            );
        }
    }

    #[test]
    fn strict_loopback_origin_uses_default_ports_when_omitted() {
        assert_eq!(
            loopback_origin_port(&HeaderValue::from_static("http://localhost")),
            Some(80)
        );
        assert_eq!(
            loopback_origin_port(&HeaderValue::from_static("https://localhost")),
            Some(443)
        );
    }

    #[test]
    fn resolve_bind_address_enforces_loopback_when_public_access_disabled() {
        let _lock = env_lock().lock().expect("env lock");
        let _bind = EnvGuard::set("BIND", "0.0.0.0:4040");
        let resolved = resolve_bind_address(4041, false).unwrap_err().fallback;
        assert_eq!(resolved.ip().to_string(), "127.0.0.1");
        assert_eq!(resolved.port(), 4040);
    }

    #[test]
    fn resolve_bind_address_allows_loopback_and_invalid_fallback() {
        let _lock = env_lock().lock().expect("env lock");
        let _default = EnvGuard::remove("BIND");
        let loopback = resolve_bind_address(4041, false).unwrap();
        assert_eq!(loopback, SocketAddr::from(([127, 0, 0, 1], 4041)));

        let _bind = EnvGuard::set("BIND", "bad:host");
        let fallback = resolve_bind_address(4041, false).unwrap_err().fallback;
        assert_eq!(fallback, SocketAddr::from(([127, 0, 0, 1], 4041)));
    }
}
