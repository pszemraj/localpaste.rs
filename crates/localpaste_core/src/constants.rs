//! Shared constants used across LocalPaste crates.

/// Default API port for LocalPaste.
pub const DEFAULT_PORT: u16 = 38411;

/// Default maximum paste size accepted by the API layer.
pub const DEFAULT_MAX_PASTE_SIZE: usize = 10 * 1024 * 1024;
/// Maximum combined source byte size allowed for diff generation.
pub const MAX_DIFF_INPUT_BYTES: usize = 1024 * 1024;

/// Default autosave interval in milliseconds.
pub const DEFAULT_AUTO_SAVE_INTERVAL_MS: u64 = 2_000;
/// Default minimum interval between persisted paste versions.
pub const DEFAULT_PASTE_VERSION_INTERVAL_SECS: u64 = 0;
/// Default maximum historical snapshots retained per paste.
pub const DEFAULT_PASTE_VERSION_RETENTION_LIMIT: usize = MAX_PASTE_VERSION_RETENTION_LIMIT;
/// Maximum accepted value for historical snapshots retained per paste under the serialized metadata model.
pub const MAX_PASTE_VERSION_RETENTION_LIMIT: usize = 1_000;

/// Default upper bound for sidebar search result sets.
pub const DEFAULT_SEARCH_PASTES_LIMIT: usize = 512;

/// Default base URL for CLI/API clients.
pub const DEFAULT_CLI_SERVER_URL: &str = "http://localhost:38411";
/// Discovery filename for the active embedded API address.
pub const API_ADDR_FILE_NAME: &str = ".api-addr";
/// Response header used by CLI discovery to identify LocalPaste endpoints.
pub const LOCALPASTE_SERVER_HEADER: &str = "x-localpaste-server";
/// Response header value used by CLI discovery to identify LocalPaste endpoints.
pub const LOCALPASTE_SERVER_VALUE: &str = "1";
/// Header carrying an opaque continuation cursor for the paste list routes.
pub const PASTE_LIST_NEXT_CURSOR_HEADER: &str = "x-localpaste-next-cursor";
/// Header identifying a response that supports paste list cursors, including on the last page.
pub const PASTE_LIST_PAGINATION_HEADER: &str = "x-localpaste-list-pagination";
/// Version of the paste list cursor protocol supported by this client and server.
pub const PASTE_LIST_PAGINATION_VERSION: &str = "cursor-v1";
/// Maximum number of metadata rows returned by a paste list request.
pub const MAX_PASTE_LIST_PAGE_SIZE: usize = 100;

/// Process-lifetime owner lock file used to detect active writers safely.
pub const DB_OWNER_LOCK_FILE_NAME: &str = "db.owner.lock";
