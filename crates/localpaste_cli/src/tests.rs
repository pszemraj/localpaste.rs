//! Unit tests for the `lpaste` CLI entrypoint module.

use super::discovery::test_exports::{
    api_url, default_resolution_connect_hint, discovered_server_from_file_with_reachability,
    discovery_probe_response_looks_like_localpaste,
};
use super::output::test_exports::error_message_for_response;
use super::{classify_command, ApiCommand, Cli, Commands, VersionAction};
use super::{
    format_delete_output, format_diff_output, format_equal_output, format_get_output,
    format_summary_output, normalize_server, paste_id_and_name, quiet_on_closed_stdout,
    resolve_server, resolve_server_with_source, ServerResolutionSource,
};
use clap::{CommandFactory, Parser};
use localpaste_core::config::api_addr_file_path_from_env_or_default;
use localpaste_core::diff::{unified_diff_lines, DiffResponse, EqualResponse};
use localpaste_core::env::{env_lock, EnvGuard};
use localpaste_core::{
    DEFAULT_CLI_SERVER_URL, DEFAULT_PORT, LOCALPASTE_SERVER_HEADER, LOCALPASTE_SERVER_VALUE,
};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;
use std::time::{SystemTime, UNIX_EPOCH};

struct DiscoveryTestEnv {
    _db_path_guard: EnvGuard,
    _lp_server_guard: EnvGuard,
    discovery_path: std::path::PathBuf,
}

impl DiscoveryTestEnv {
    fn new(label: &str, lp_server: Option<&str>) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let db_path = std::env::temp_dir().join(format!("lpaste-cli-{}-{}", label, nonce));
        let db_path = db_path.join("db");
        let db_path_string = db_path.to_string_lossy().to_string();
        let db_path_guard = EnvGuard::set("DB_PATH", db_path_string.as_str());
        let lp_server_guard = match lp_server {
            Some(value) => EnvGuard::set("LP_SERVER", value),
            None => EnvGuard::remove("LP_SERVER"),
        };

        let discovery_path = api_addr_file_path_from_env_or_default().unwrap();
        if let Some(parent) = discovery_path.parent() {
            std::fs::create_dir_all(parent).expect("create discovery dir");
        }

        Self {
            _db_path_guard: db_path_guard,
            _lp_server_guard: lp_server_guard,
            discovery_path,
        }
    }

    fn write_discovery(&self, value: &str) {
        std::fs::write(&self.discovery_path, value).expect("write discovery");
    }
}

impl Drop for DiscoveryTestEnv {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.discovery_path);
    }
}

fn with_discovery_env<T>(
    label: &str,
    lp_server: Option<&str>,
    test: impl FnOnce(&DiscoveryTestEnv) -> T,
) -> T {
    let _lock = env_lock().lock().expect("env lock");
    let env = DiscoveryTestEnv::new(label, lp_server);
    test(&env)
}

fn bind_reachable_discovery(env: &DiscoveryTestEnv) -> (String, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let discovered = format!("http://{}", listener.local_addr().expect("listener addr"));
    env.write_discovery(discovered.as_str());
    (discovered, listener)
}

#[derive(Clone, Copy)]
enum SearchCommandVariant {
    Search,
    SearchMeta,
}

fn assert_search_command_parse<const N: usize>(
    args: [&str; N],
    expected_variant: SearchCommandVariant,
    expected_query: &str,
    expected_case_sensitive: Option<bool>,
) {
    let cli = Cli::try_parse_from(args).expect("cli should parse search command");
    match (expected_variant, cli.command) {
        (
            SearchCommandVariant::Search,
            Commands::Search {
                query,
                case_sensitive,
                case_insensitive,
            },
        )
        | (
            SearchCommandVariant::SearchMeta,
            Commands::SearchMeta {
                query,
                case_sensitive,
                case_insensitive,
            },
        ) => {
            assert_eq!(query, expected_query);
            let parsed_case_sensitive = if case_sensitive {
                Some(true)
            } else if case_insensitive {
                Some(false)
            } else {
                None
            };
            assert_eq!(parsed_case_sensitive, expected_case_sensitive);
        }
        (SearchCommandVariant::Search, _) => panic!("expected search command"),
        (SearchCommandVariant::SearchMeta, _) => panic!("expected search-meta command"),
    }
}

struct LocalpasteProbeServer {
    shutdown_tx: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl LocalpasteProbeServer {
    fn new(listener: TcpListener) -> Self {
        let (shutdown_tx, shutdown_rx) = mpsc::channel::<()>();
        listener
            .set_nonblocking(true)
            .expect("set listener non-blocking");
        let worker = thread::spawn(move || loop {
            if shutdown_rx.try_recv().is_ok() {
                break;
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                    let _ = stream.set_write_timeout(Some(Duration::from_millis(250)));
                    let mut request_buf = [0_u8; 1024];
                    let _ = stream.read(&mut request_buf);
                    let body = "[]";
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n{}: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        LOCALPASTE_SERVER_HEADER,
                        LOCALPASTE_SERVER_VALUE,
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(response.as_bytes());
                }
                Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(_) => break,
            }
        });
        Self {
            shutdown_tx,
            worker: Some(worker),
        }
    }
}

impl Drop for LocalpasteProbeServer {
    fn drop(&mut self) {
        let _ = self.shutdown_tx.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

fn bind_localpaste_discovery(env: &DiscoveryTestEnv) -> (String, LocalpasteProbeServer) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
    let discovered = format!("http://{}", listener.local_addr().expect("listener addr"));
    env.write_discovery(discovered.as_str());
    let server = LocalpasteProbeServer::new(listener);
    (discovered, server)
}

fn assert_resolve_server_falls_back_to_default(label: &str, discovery: &str) {
    with_discovery_env(label, None, |env| {
        env.write_discovery(discovery);
        assert_eq!(resolve_server(None), DEFAULT_CLI_SERVER_URL);
    });
}

#[test]
fn normalize_server_matrix() {
    let cases = [
        (
            DEFAULT_CLI_SERVER_URL.to_string(),
            format!("http://127.0.0.1:{}", DEFAULT_PORT),
        ),
        (
            format!("https://localhost:{}", DEFAULT_PORT),
            format!("https://localhost:{}", DEFAULT_PORT),
        ),
        (
            format!("http://127.0.0.1:{}/", DEFAULT_PORT),
            format!("http://127.0.0.1:{}", DEFAULT_PORT),
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(normalize_server(input), expected);
    }
}

#[test]
fn default_cli_server_url_uses_default_port_constant() {
    assert_eq!(
        DEFAULT_CLI_SERVER_URL,
        format!("http://localhost:{}", DEFAULT_PORT)
    );
}

#[test]
fn error_message_for_response_matrix_covers_json_reason_and_passthrough() {
    let cases = [
        (
            reqwest::StatusCode::NOT_FOUND,
            r#"{"error":"Not found"}"#,
            "Not found",
        ),
        (reqwest::StatusCode::BAD_REQUEST, "   ", "Bad Request"),
        (
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            "raw failure body",
            "raw failure body",
        ),
    ];

    for (status, body, expected) in cases {
        assert_eq!(error_message_for_response(status, body), expected);
    }
}

#[test]
fn paste_id_and_name_requires_both_fields() {
    let cases = [
        (
            serde_json::json!({
                "id": "abc123",
                "name": "demo"
            }),
            Some(("abc123", "demo")),
        ),
        (
            serde_json::json!({
                "id": "abc123"
            }),
            None,
        ),
    ];
    for (paste, expected) in cases {
        assert_eq!(paste_id_and_name(&paste), expected);
    }
}

#[test]
fn json_output_helpers_preserve_payload_shape() {
    let pastes = vec![serde_json::json!({
        "id": "abc123",
        "name": "demo"
    })];
    let paste = serde_json::json!({
        "id": "abc123",
        "name": "demo",
        "content": "hello"
    });
    let response = serde_json::json!({ "success": true });

    let summary_rendered =
        format_summary_output(&pastes, true).expect("summary json output should render");
    let summary_parsed: serde_json::Value =
        serde_json::from_str(&summary_rendered).expect("rendered summary should be valid json");
    assert_eq!(summary_parsed[0]["id"], "abc123");
    assert_eq!(summary_parsed[0]["name"], "demo");

    let get_rendered = format_get_output(&paste, true).expect("get json output should render");
    let get_parsed: serde_json::Value =
        serde_json::from_str(&get_rendered).expect("rendered get should be valid json");
    assert_eq!(get_parsed["content"], "hello");

    let delete_rendered =
        format_delete_output("abc123", &response, true).expect("delete json output should render");
    let delete_parsed: serde_json::Value =
        serde_json::from_str(&delete_rendered).expect("rendered delete should be valid json");
    assert_eq!(delete_parsed["success"], true);
}

#[test]
fn cli_diff_output_stays_line_oriented_without_trailing_newlines() {
    let diff = DiffResponse {
        equal: false,
        unified: unified_diff_lines("old", "new"),
    };
    assert_eq!(
        format_diff_output(&diff, false).expect("diff output"),
        "-old\n+new"
    );
}

#[test]
fn cli_diff_output_normalizes_embedded_line_endings() {
    let diff = DiffResponse {
        equal: false,
        unified: unified_diff_lines("old\n", "new\n"),
    };
    assert_eq!(
        format_diff_output(&diff, false).expect("diff output"),
        "-old\n+new"
    );
}

#[test]
fn cli_equal_output_formats_boolean_shape_for_text_and_json() {
    let equal = EqualResponse { equal: true };
    assert_eq!(
        format_equal_output(&equal, false).expect("text equal output"),
        "equal"
    );
    assert_eq!(
        format_equal_output(&equal, true).expect("json equal output"),
        "{\n  \"equal\": true\n}"
    );

    let different = EqualResponse { equal: false };
    assert_eq!(
        format_equal_output(&different, false).expect("text different output"),
        "different"
    );
}

/// Writer whose every write fails with the given error kind.
struct FailingWriter(std::io::ErrorKind);

impl Write for FailingWriter {
    fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
        Err(self.0.into())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Err(self.0.into())
    }
}

#[test]
fn closed_stdout_ends_output_quietly_while_other_write_errors_still_fail() {
    let write_result = |kind| -> Result<(), Box<dyn std::error::Error>> {
        writeln!(FailingWriter(kind), "output")?;
        Ok(())
    };

    assert!(quiet_on_closed_stdout(write_result(std::io::ErrorKind::BrokenPipe)).is_ok());
    assert!(quiet_on_closed_stdout(write_result(std::io::ErrorKind::PermissionDenied)).is_err());
    assert!(quiet_on_closed_stdout(Err("server unreachable".into())).is_err());
    assert!(quiet_on_closed_stdout(Ok(())).is_ok());
}

#[test]
fn api_url_matrix_covers_encoding_and_base_path_append() {
    let cases = [
        (
            format!("http://127.0.0.1:{}", DEFAULT_PORT),
            ["api", "paste", "id/with?reserved#chars"],
            format!(
                "http://127.0.0.1:{}/api/paste/id%2Fwith%3Freserved%23chars",
                DEFAULT_PORT
            ),
        ),
        (
            format!("http://127.0.0.1:{}/base", DEFAULT_PORT),
            ["api", "paste", "abc123"],
            format!("http://127.0.0.1:{}/base/api/paste/abc123", DEFAULT_PORT),
        ),
    ];

    for (base, segments, expected) in cases {
        let url = api_url(base.as_str(), &segments).expect("api_url should build");
        assert_eq!(url.as_str(), expected);
    }
}

#[test]
fn cli_parses_search_meta_subcommand() {
    assert_search_command_parse(
        ["lpaste", "search-meta", "needle"],
        SearchCommandVariant::SearchMeta,
        "needle",
        None,
    );
}

#[test]
fn cli_parses_case_sensitive_search_flags() {
    assert_search_command_parse(
        ["lpaste", "search", "--case-sensitive", "Needle"],
        SearchCommandVariant::Search,
        "Needle",
        Some(true),
    );
    assert_search_command_parse(
        ["lpaste", "search", "--case-insensitive", "Needle"],
        SearchCommandVariant::Search,
        "Needle",
        Some(false),
    );
    assert_search_command_parse(
        ["lpaste", "search-meta", "--case-insensitive", "Needle"],
        SearchCommandVariant::SearchMeta,
        "Needle",
        Some(false),
    );
}

#[test]
fn cli_rejects_conflicting_case_search_flags() {
    let err = match Cli::try_parse_from([
        "lpaste",
        "search",
        "--case-sensitive",
        "--case-insensitive",
        "Needle",
    ]) {
        Ok(_) => panic!("conflicting search case flags should fail"),
        Err(err) => err,
    };

    assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
}

#[test]
fn cli_parses_versions_and_get_version_subcommands() {
    let versions = Cli::try_parse_from(["lpaste", "versions", "abc", "--limit", "25"])
        .expect("cli should parse versions");
    match versions.command {
        Commands::Versions { id, limit } => {
            assert_eq!(id, "abc");
            assert_eq!(limit, 25);
        }
        _ => panic!("expected versions command"),
    }

    let get_version = Cli::try_parse_from(["lpaste", "get-version", "abc", "123"])
        .expect("cli should parse get-version");
    match get_version.command {
        Commands::GetVersion { id, version_id_ms } => {
            assert_eq!(id, "abc");
            assert_eq!(version_id_ms, 123);
        }
        _ => panic!("expected get-version command"),
    }
}

#[test]
fn cli_parses_diff_equal_and_reset_commands() {
    let diff = Cli::try_parse_from([
        "lpaste",
        "diff",
        "left",
        "right",
        "--left-version",
        "10",
        "--right-version",
        "20",
    ])
    .expect("cli should parse diff");
    match diff.command {
        Commands::Diff {
            left_id,
            right_id,
            left_version,
            right_version,
        } => {
            assert_eq!(left_id, "left");
            assert_eq!(right_id, "right");
            assert_eq!(left_version, Some(10));
            assert_eq!(right_version, Some(20));
        }
        _ => panic!("expected diff command"),
    }

    let equal =
        Cli::try_parse_from(["lpaste", "equal", "left", "right"]).expect("cli should parse equal");
    match equal.command {
        Commands::Equal {
            left_id,
            right_id,
            left_version,
            right_version,
        } => {
            assert_eq!(left_id, "left");
            assert_eq!(right_id, "right");
            assert_eq!(left_version, None);
            assert_eq!(right_version, None);
        }
        _ => panic!("expected equal command"),
    }

    let restore = Cli::try_parse_from(["lpaste", "restore", "abc", "123"]).unwrap();
    assert!(matches!(
        restore.command,
        Commands::Restore {
            version_id_ms: 123,
            ..
        }
    ));
    let reset = Cli::try_parse_from(["lpaste", "reset-hard", "abc", "123", "--yes"])
        .expect("cli should parse reset-hard");
    match reset.command {
        Commands::ResetHard {
            id,
            version_id_ms,
            yes,
        } => {
            assert_eq!(id, "abc");
            assert_eq!(version_id_ms, 123);
            assert!(yes);
        }
        _ => panic!("expected reset-hard command"),
    }
}

#[test]
fn cli_previews_hard_reset_without_yes_and_applies_with_it() {
    for (args, preview) in [(&[][..], true), (&["--yes"][..], false)] {
        let parsed = Cli::try_parse_from(
            ["lpaste", "reset-hard", "abc", "123"]
                .into_iter()
                .chain(args.iter().copied()),
        )
        .expect("parse hard reset");
        let Ok(ApiCommand::ApplyVersion {
            action,
            id,
            version_id_ms,
        }) = classify_command(parsed.command)
        else {
            panic!("expected version action");
        };
        assert_eq!(id, "abc");
        assert_eq!(version_id_ms, 123);
        if preview {
            assert!(matches!(action, VersionAction::PreviewHardReset));
        } else {
            assert!(matches!(action, VersionAction::HardReset));
        }
    }
}

#[test]
fn cli_parses_duplicate_version_subcommand() {
    let duplicate = Cli::try_parse_from([
        "lpaste",
        "duplicate-version",
        "abc",
        "99",
        "--name",
        "from-version",
    ])
    .expect("cli should parse duplicate-version");
    match duplicate.command {
        Commands::DuplicateVersion {
            id,
            version_id_ms,
            name,
        } => {
            assert_eq!(id, "abc");
            assert_eq!(version_id_ms, 99);
            assert_eq!(name.as_deref(), Some("from-version"));
        }
        _ => panic!("expected duplicate-version command"),
    }
}

#[test]
fn cli_parses_no_discovery_flag() {
    let cli = Cli::try_parse_from(["lpaste", "--no-discovery", "list"])
        .expect("cli should parse no-discovery flag");
    assert!(cli.no_discovery);
}

#[test]
fn cli_global_connection_flags_parse_before_and_after_subcommand() {
    let before = Cli::try_parse_from([
        "lpaste",
        "--server",
        "http://127.0.0.1:45556",
        "--timeout",
        "9",
        "list",
    ])
    .expect("global flags should parse before the subcommand");
    assert_eq!(before.server.as_deref(), Some("http://127.0.0.1:45556"));
    assert_eq!(before.timeout.get(), 9);

    let after = Cli::try_parse_from([
        "lpaste",
        "list",
        "--server",
        "http://127.0.0.1:45556",
        "--timeout",
        "9",
    ])
    .expect("global flags should parse after the subcommand");
    assert_eq!(after.server.as_deref(), Some("http://127.0.0.1:45556"));
    assert_eq!(after.timeout.get(), 9);
}

#[test]
fn cli_rejects_zero_timeout() {
    let err = match Cli::try_parse_from(["lpaste", "--timeout", "0", "list"]) {
        Ok(_) => panic!("zero timeout should be rejected"),
        Err(err) => err,
    };
    assert_eq!(err.kind(), clap::error::ErrorKind::ValueValidation);
}

#[test]
fn cli_help_describes_version_and_reset_arguments() {
    let mut cli = Cli::command();
    let mut diff = cli
        .find_subcommand_mut("diff")
        .expect("diff subcommand should exist")
        .clone();
    let mut reset = cli
        .find_subcommand_mut("reset-hard")
        .expect("reset-hard subcommand should exist")
        .clone();

    let mut diff_help = Vec::new();
    diff.write_long_help(&mut diff_help)
        .expect("diff help should render");
    let diff_help = String::from_utf8(diff_help).expect("diff help utf8");
    assert!(diff_help.contains("Left-hand paste id"));
    assert!(diff_help.contains("Optional historical version id for the left-hand paste"));

    let mut reset_help = Vec::new();
    reset
        .write_long_help(&mut reset_help)
        .expect("reset help should render");
    let reset_help = String::from_utf8(reset_help).expect("reset help utf8");
    assert!(reset_help.contains("Omit to preview the snapshot removal count"));
    assert!(reset_help.contains("Historical version timestamp id in milliseconds"));
}

#[test]
fn resolve_server_prefers_explicit_over_discovery() {
    with_discovery_env("explicit", None, |env| {
        env.write_discovery("http://127.0.0.1:45555");
        assert_eq!(
            resolve_server(Some("http://127.0.0.1:45556".to_string())),
            "http://127.0.0.1:45556"
        );
    });
}

#[test]
fn resolve_server_with_source_matrix_covers_precedence_and_no_discovery_mode() {
    with_discovery_env("source-matrix", None, |env| {
        let (discovered, _server) = bind_localpaste_discovery(env);

        let explicit =
            resolve_server_with_source(Some("http://127.0.0.1:45556".to_string()), true).unwrap();
        assert_eq!(explicit.0, "http://127.0.0.1:45556");
        assert_eq!(explicit.1, ServerResolutionSource::Explicit);

        let discovered_source = resolve_server_with_source(None, true).unwrap();
        assert_eq!(discovered_source.0, discovered);
        assert_eq!(discovered_source.1, ServerResolutionSource::Discovery);

        let no_discovery = resolve_server_with_source(None, false).unwrap();
        assert_eq!(no_discovery.0, DEFAULT_CLI_SERVER_URL);
        assert_eq!(no_discovery.1, ServerResolutionSource::Default);
    });
}

#[test]
fn resolve_server_fallback_matrix_for_invalid_unreachable_and_non_loopback_discovery() {
    let cases = [
        ("invalid", "not a url"),
        // Unknown scheme is parseable but has no known default port, so reachability
        // check always treats it as unavailable.
        ("stale", "custom-scheme://discovery-host"),
        ("non-loopback-host", "http://example.com:45555"),
    ];

    for (label, discovery) in cases {
        assert_resolve_server_falls_back_to_default(label, discovery);
    }
}

#[test]
fn discovered_server_file_returns_none_when_reachability_check_fails() {
    with_discovery_env("stub-unreachable", None, |env| {
        env.write_discovery("http://127.0.0.1:45555");
        let discovered = discovered_server_from_file_with_reachability(|_| false);
        assert!(discovered.is_none());
    });
}

#[test]
fn resolve_server_discovery_matrix_handles_absent_blank_and_non_localpaste_endpoints() {
    with_discovery_env("discovery", None, |env| {
        let (discovered, _server) = bind_localpaste_discovery(env);
        assert_eq!(resolve_server(None), discovered);
    });
    if let Ok(listener) = TcpListener::bind("[::1]:0") {
        with_discovery_env("ipv6", None, |env| {
            let discovered = format!("http://{}", listener.local_addr().expect("IPv6 address"));
            env.write_discovery(&discovered);
            let _server = LocalpasteProbeServer::new(listener);
            assert_eq!(resolve_server(None), discovered);
        });
    }
    with_discovery_env("blank-explicit", None, |env| {
        let (discovered, _server) = bind_localpaste_discovery(env);
        assert_eq!(resolve_server(Some("   ".to_string())), discovered);
    });
    with_discovery_env("non-localpaste", None, |env| {
        let (_discovered, _listener) = bind_reachable_discovery(env);
        assert_eq!(resolve_server(None), DEFAULT_CLI_SERVER_URL);
    });
}

#[test]
fn discovery_identity_probe_requires_localpaste_headers() {
    let valid = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\n{}: {}\r\n\r\n[]",
        LOCALPASTE_SERVER_HEADER, LOCALPASTE_SERVER_VALUE
    );
    assert!(discovery_probe_response_looks_like_localpaste(
        valid.as_bytes()
    ));

    let missing_headers = concat!(
        "HTTP/1.1 200 OK\r\n",
        "Content-Type: application/json\r\n",
        "\r\n",
        "[]"
    )
    .as_bytes();
    assert!(!discovery_probe_response_looks_like_localpaste(
        missing_headers
    ));
}

#[test]
fn discovery_host_loopback_allows_only_local_targets() {
    assert!(localpaste_core::text::is_loopback_host("localhost"));
    assert!(localpaste_core::text::is_loopback_host("127.0.0.1"));
    assert!(localpaste_core::text::is_loopback_host("::1"));
    assert!(!localpaste_core::text::is_loopback_host("example.com"));
    assert!(!localpaste_core::text::is_loopback_host("192.168.1.20"));
}

#[test]
fn lp_server_env_value_beats_discovery_file() {
    with_discovery_env("env", Some("http://127.0.0.1:47777"), |env| {
        env.write_discovery("http://127.0.0.1:48888");
        let cli = Cli::parse_from(["lpaste", "list"]);
        assert_eq!(resolve_server(cli.server), "http://127.0.0.1:47777");
    });
}

#[test]
fn default_resolution_connect_hint_only_applies_to_default_source() {
    assert!(default_resolution_connect_hint(ServerResolutionSource::Default).is_some());
    assert!(default_resolution_connect_hint(ServerResolutionSource::Explicit).is_none());
    assert!(default_resolution_connect_hint(ServerResolutionSource::Discovery).is_none());
}
