//! CLI server URL construction and endpoint discovery helpers.

use localpaste_core::{DEFAULT_CLI_SERVER_URL, LOCALPASTE_SERVER_HEADER, LOCALPASTE_SERVER_VALUE};
use std::io::{BufRead, BufReader, Read, Write};
use std::time::Duration;

/// An HTTP client and the only server selected for this invocation.
pub(super) struct Connection {
    pub client: reqwest::Client,
    pub server: String,
    pub source: ServerResolutionSource,
}

impl Connection {
    /// Resolve and validate the endpoint before building a client that connects directly.
    ///
    /// # Arguments
    /// - `server`: Explicit endpoint, when supplied.
    /// - `allow_discovery`: Whether to require GUI discovery when there is no explicit endpoint.
    /// - `timeout`: Deadline for each HTTP request, including its response body.
    /// - `timing`: Whether to print the resolution source.
    ///
    /// # Returns
    /// A client and its resolved server endpoint.
    ///
    /// # Errors
    /// Returns an error if discovery, URL validation or client construction fails.
    pub(super) fn open(
        server: Option<String>,
        allow_discovery: bool,
        timeout: Duration,
        timing: bool,
    ) -> Result<Self, String> {
        let (server, source) = resolve_server_with_source(server, allow_discovery)?;
        let server = normalize_server(server);
        let url = api_url(&server, &[])?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err("Server URL must use HTTP or HTTPS and include a host.".to_string());
        }
        let client = reqwest::Client::builder()
            // A paste may contain secrets. Send it directly to the chosen endpoint.
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(timeout)
            .build()
            .map_err(|err| format!("Could not initialize HTTP client: {err}"))?;
        if timing {
            eprintln!("[server] resolved via {}", source.as_str());
        }
        Ok(Self {
            client,
            server,
            source,
        })
    }
}

/// Builds an API URL by appending path segments to a validated server base URL.
///
/// # Arguments
/// - `server`: Server base URL.
/// - `segments`: Path segments to append to the base URL.
///
/// # Returns
/// A valid API URL.
///
/// # Errors
/// Returns an error when the server base URL is invalid or cannot accept path segments.
pub(super) fn api_url(server: &str, segments: &[&str]) -> Result<reqwest::Url, String> {
    let mut url = reqwest::Url::parse(server)
        .map_err(|err| format!("Invalid server URL '{}': {}", server, err))?;
    let mut path = url
        .path_segments_mut()
        .map_err(|_| "Server URL cannot be used as an API base".to_string())?;
    path.pop_if_empty();
    for segment in segments {
        path.push(segment);
    }
    drop(path);
    Ok(url)
}

/// Builds an API URL or exits with the action-specific CLI error prefix.
///
/// # Arguments
/// - `server`: Server base URL.
/// - `action`: User-facing action label for the error prefix.
/// - `segments`: Path segments to append to the base URL.
///
/// # Returns
/// A valid API URL.
pub(super) fn api_url_or_exit(server: &str, action: &str, segments: &[&str]) -> reqwest::Url {
    match api_url(server, segments) {
        Ok(url) => url,
        Err(message) => {
            eprintln!("{} failed: {}", action, message);
            std::process::exit(1);
        }
    }
}

/// Normalizes equivalent localhost server strings to a stable no-trailing-slash form.
///
/// # Returns
/// A normalized server URL string when parsing succeeds, otherwise the original input.
pub(super) fn normalize_server(server: String) -> String {
    if let Ok(mut url) = reqwest::Url::parse(&server) {
        let should_normalize_localhost =
            url.scheme().eq_ignore_ascii_case("http") && url.host_str() == Some("localhost");
        if should_normalize_localhost && url.set_host(Some("127.0.0.1")).is_err() {
            return server;
        }
        let mut normalized = url.to_string();
        while normalized.ends_with('/') {
            normalized.pop();
        }
        return normalized;
    }
    server
}

const DISCOVERY_PROBE_MAX_HEADER_BYTES: usize = 16 * 1024;

/// Checks the status line and identity headers of a complete metadata response.
///
/// # Returns
/// Whether the response identifies a LocalPaste API.
pub(super) fn matches_api_identity(headers: &[u8]) -> bool {
    let headers = String::from_utf8_lossy(headers);
    let mut lines = headers.split("\r\n");
    let status = lines.next().unwrap_or_default();
    if !(status.starts_with("HTTP/1.1 200") || status.starts_with("HTTP/1.0 200")) {
        return false;
    }

    let mut has_json_content_type = false;
    let mut has_nosniff = false;
    let mut has_frame_deny = false;
    let mut has_localpaste_server = false;
    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name = name.trim().to_ascii_lowercase();
        let value = value.trim().to_ascii_lowercase();
        match name.as_str() {
            "content-type" if value.contains("application/json") => {
                has_json_content_type = true;
            }
            "x-content-type-options" if value == "nosniff" => {
                has_nosniff = true;
            }
            "x-frame-options" if value == "deny" => {
                has_frame_deny = true;
            }
            header if header == LOCALPASTE_SERVER_HEADER && value == LOCALPASTE_SERVER_VALUE => {
                has_localpaste_server = true;
            }
            _ => {}
        }
    }

    has_json_content_type && has_nosniff && has_frame_deny && has_localpaste_server
}

fn discovery_server_is_localpaste(url: &reqwest::Url) -> bool {
    if !url.scheme().eq_ignore_ascii_case("http") {
        return false;
    }

    let Ok(mut probe_url) = api_url(url.as_str(), &["api", "pastes", "meta"]) else {
        return false;
    };
    probe_url.query_pairs_mut().append_pair("limit", "1");

    let Some(host) = url.host_str() else {
        return false;
    };
    if !localpaste_core::text::is_loopback_host(host) {
        return false;
    }
    let host_header = match url.port() {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    };
    let mut request_target = probe_url.path().to_string();
    if request_target.is_empty() {
        request_target.push('/');
    }
    if let Some(query) = probe_url.query() {
        request_target.push('?');
        request_target.push_str(query);
    }
    let probe_request = format!(
        "GET {} HTTP/1.1\r\nHost: {}\r\nAccept: application/json\r\nConnection: close\r\n\r\n",
        request_target, host_header
    );

    let timeout = Duration::from_millis(250);
    let Ok(addrs) = url.socket_addrs(|| None) else {
        return false;
    };
    'probe: for addr in addrs {
        let Ok(mut stream) = std::net::TcpStream::connect_timeout(&addr, timeout) else {
            continue;
        };
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(timeout));
        if stream.write_all(probe_request.as_bytes()).is_err() {
            continue;
        }
        let mut reader = BufReader::new(stream.take(DISCOVERY_PROBE_MAX_HEADER_BYTES as u64));
        let mut headers = Vec::new();
        while !headers.ends_with(b"\r\n\r\n") {
            if !matches!(reader.read_until(b'\n', &mut headers), Ok(1..)) {
                continue 'probe;
            }
        }
        if matches_api_identity(&headers) {
            return true;
        }
    }
    false
}

/// Reads the discovery file and returns its URL only when the supplied reachability check accepts it.
///
/// # Arguments
/// - `path`: Discovery file path.
/// - `is_reachable`: Reachability predicate used to validate the discovered URL.
///
/// # Returns
/// The store-specific URL when the listener answers for the selected directory.
pub(super) fn discovered_server_from_file_with_reachability<F>(
    path: std::path::PathBuf,
    is_reachable: F,
) -> Option<String>
where
    F: Fn(&reqwest::Url) -> bool,
{
    let raw = std::fs::read_to_string(&path).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let server = normalize_server(trimmed.to_string());
    let mut url = reqwest::Url::parse(&server).ok()?;
    if url.path() != "/" || url.query().is_some() || url.fragment().is_some() {
        return None;
    }
    // A port can be reused even between a successful probe and the real
    // request. Keep the directory prefix on the base URL used for both.
    let prefix = localpaste_core::config::api_discovery_prefix(path.parent()?).ok()?;
    url.set_path(&prefix);
    is_reachable(&url).then(|| url.to_string())
}

fn discovered_server_from_file() -> Result<Option<String>, String> {
    let path = localpaste_core::config::api_addr_file_path_from_env_or_default()?;
    Ok(discovered_server_from_file_with_reachability(
        path,
        discovery_server_is_localpaste,
    ))
}

/// Describes how the CLI selected its server endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ServerResolutionSource {
    /// The user supplied `--server` or `LP_SERVER`.
    Explicit,
    /// The endpoint came from a validated discovery file.
    Discovery,
    /// The built-in default endpoint was used.
    Default,
}

impl ServerResolutionSource {
    /// Returns the stable diagnostic label for this resolution source.
    ///
    /// # Returns
    /// A stable diagnostic label.
    pub(super) fn as_str(self) -> &'static str {
        match self {
            ServerResolutionSource::Explicit => "explicit-or-env",
            ServerResolutionSource::Discovery => "discovery-file",
            ServerResolutionSource::Default => "default",
        }
    }
}

/// Returns the default-endpoint connection hint when a resolution source benefits from it.
///
/// # Returns
/// A CLI hint for default resolution, or `None` for explicit/discovered endpoints.
pub(super) fn default_resolution_connect_hint(
    source: ServerResolutionSource,
) -> Option<&'static str> {
    match source {
        ServerResolutionSource::Default => Some(
            "Hint: CLI/server default endpoint mismatch is possible across mixed versions. Set --server (or LP_SERVER) explicitly.",
        ),
        ServerResolutionSource::Explicit | ServerResolutionSource::Discovery => None,
    }
}

/// Describe request and response-read timeouts explicitly in the CLI.
///
/// # Returns
/// The error text with a timeout prefix when the request exceeded its deadline.
pub(super) fn request_error(err: reqwest::Error) -> String {
    if err.is_timeout() {
        format!("request timed out: {err}")
    } else {
        err.to_string()
    }
}

/// Sends a request and adds endpoint resolution details to connection errors.
///
/// # Arguments
/// - `request`: Prepared request to send.
/// - `source`: How the endpoint was chosen.
/// - `server`: Resolved endpoint for diagnostics.
///
/// # Returns
/// The HTTP response, regardless of status.
///
/// # Errors
/// Returns the request error text, with a connection hint where applicable.
pub(super) async fn send(
    request: reqwest::RequestBuilder,
    source: ServerResolutionSource,
    server: &str,
) -> Result<reqwest::Response, String> {
    request.send().await.map_err(|err| {
        let connect = err.is_connect();
        let mut message = request_error(err);
        if connect {
            message.push_str(&format!(
                "\nCould not connect to '{server}' (resolved via {}).",
                source.as_str()
            ));
            if let Some(hint) = default_resolution_connect_hint(source) {
                message.push('\n');
                message.push_str(hint);
            }
        }
        message
    })
}

/// Sends a request or exits after reporting the error.
///
/// # Arguments
/// - `request`: Request builder ready to send.
/// - `action`: User-facing action label for diagnostics.
/// - `source`: Source used to resolve the server endpoint.
/// - `server`: Resolved server endpoint string.
///
/// # Returns
/// The HTTP response when the request sends successfully.
pub(super) async fn send_or_exit(
    request: reqwest::RequestBuilder,
    action: &str,
    source: ServerResolutionSource,
    server: &str,
) -> reqwest::Response {
    match send(request, source, server).await {
        Ok(response) => response,
        Err(message) => {
            eprintln!("{action} failed: {message}");
            std::process::exit(1);
        }
    }
}

/// Resolves the server endpoint together with the source used to choose it.
///
/// # Arguments
/// - `server`: Explicit server value from CLI/env resolution, when present.
/// - `allow_discovery`: Whether the `.api-addr` discovery file may be probed.
///
/// # Returns
/// The resolved server URL and the source used to choose it.
///
/// # Errors
/// Returns an error if discovery cannot select a store or verify its listener.
pub(super) fn resolve_server_with_source(
    server: Option<String>,
    allow_discovery: bool,
) -> Result<(String, ServerResolutionSource), String> {
    if let Some(explicit) = localpaste_core::text::normalize_optional_nonempty(server) {
        return Ok((explicit, ServerResolutionSource::Explicit));
    }
    if allow_discovery {
        return discovered_server_from_file()?
            .map(|discovered| (discovered, ServerResolutionSource::Discovery))
            .ok_or_else(|| {
                "No verified LocalPaste GUI endpoint for this store. Set --server (or LP_SERVER), or use --no-discovery to choose the default endpoint.".to_string()
            });
    }
    Ok((
        DEFAULT_CLI_SERVER_URL.to_string(),
        ServerResolutionSource::Default,
    ))
}

#[cfg(test)]
/// Resolves the server endpoint with discovery enabled for legacy unit tests.
///
/// # Returns
/// The resolved server URL.
///
/// # Panics
/// Panics if a test selects conflicting default stores.
pub(super) fn resolve_server(server: Option<String>) -> String {
    resolve_server_with_source(server, true).unwrap().0
}
