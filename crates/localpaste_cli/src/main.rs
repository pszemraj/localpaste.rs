//! Command-line client for the LocalPaste API.

use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::{generate, Shell};
use localpaste_core::diff::{DiffRef, DiffRequest, DiffResponse, EqualResponse};
use serde_json::Value;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

mod discovery;
mod listing;
mod new_paste;
mod output;

use discovery::{api_url_or_exit, request_error, send_or_exit, Connection};
#[cfg(test)]
use discovery::{
    normalize_server, resolve_server, resolve_server_with_source, ServerResolutionSource,
};
use output::{
    ensure_success_or_exit, format_delete_output, format_diff_output, format_equal_output,
    format_get_output, format_summary_output, format_versions_output, paste_id_and_name,
};

#[derive(Parser)]
#[command(name = "lpaste", about = "LocalPaste CLI", version)]
struct Cli {
    /// Server URL (can also be set via LP_SERVER env var).
    ///
    /// With no URL, require a discovered GUI endpoint or explicit `--no-discovery`.
    #[arg(short, long, global = true, env = "LP_SERVER")]
    server: Option<String>,

    /// Choose the default local endpoint when no server URL is given.
    ///
    /// When set, `lpaste` uses only `--server`/`LP_SERVER` or the default
    /// endpoint and performs no discovery network probe.
    #[arg(long, global = true, default_value_t = false)]
    no_discovery: bool,

    /// Output in JSON format
    #[arg(short, long, global = true)]
    json: bool,

    /// Print timing for API requests
    #[arg(long, global = true)]
    timing: bool,

    /// Request timeout in seconds (must be greater than zero)
    #[arg(short = 't', long, global = true, default_value = "30")]
    timeout: NonZeroU64,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Generate shell completions
    Completions {
        /// Shell to generate completions for
        #[arg(value_enum)]
        shell: Shell,
    },
    /// Create a new paste from stdin or a file.
    New {
        /// Read paste content from a file instead of stdin.
        #[arg(short, long)]
        file: Option<PathBuf>,
        /// Preferred recovery directory. On failure, also try the temporary and home directories.
        #[arg(long, conflicts_with = "file")]
        recovery_dir: Option<PathBuf>,
        /// Optional paste name. When omitted, the server generates one.
        #[arg(short, long)]
        name: Option<String>,
    },
    /// Fetch a paste by id and print its content.
    Get {
        /// Paste id to read.
        id: String,
    },
    /// List recent paste metadata.
    List {
        /// Maximum number of rows to return.
        #[arg(short, long, default_value = "10", value_parser = clap::value_parser!(u16).range(0..=localpaste_core::constants::MAX_PASTE_LIST_PAGE_SIZE as i64))]
        limit: u16,
        /// Follow all pages and list every paste.
        #[arg(long, conflicts_with = "limit")]
        all: bool,
    },
    /// Search pastes by full content.
    Search {
        /// Preserve case while matching the search query.
        #[arg(long, conflicts_with = "case_insensitive")]
        case_sensitive: bool,
        /// Ignore case while matching the search query.
        #[arg(long, conflicts_with = "case_sensitive")]
        case_insensitive: bool,
        /// Search query text.
        query: String,
    },
    /// Search persisted metadata only (name, tags, language, derived terms).
    SearchMeta {
        /// Preserve case while matching the search query.
        #[arg(long, conflicts_with = "case_insensitive")]
        case_sensitive: bool,
        /// Ignore case while matching the search query.
        #[arg(long, conflicts_with = "case_sensitive")]
        case_insensitive: bool,
        /// Search query text.
        query: String,
    },
    /// Permanently delete a paste by id with --yes.
    Delete {
        /// Paste id to delete.
        id: String,
        /// Confirm permanent deletion of the paste and its version history.
        #[arg(long)]
        yes: bool,
    },
    /// List stored historical versions for a paste.
    Versions {
        /// Paste id whose version history should be listed.
        id: String,
        /// Maximum number of historical versions to return.
        #[arg(short, long, default_value = "50")]
        limit: usize,
    },
    /// Fetch one stored historical version by paste id and version id.
    GetVersion {
        /// Paste id whose version should be read.
        id: String,
        /// Historical version timestamp id in milliseconds.
        version_id_ms: u64,
    },
    /// Diff two paste refs, optionally pinning each side to a historical version.
    Diff {
        /// Left-hand paste id.
        left_id: String,
        /// Right-hand paste id.
        right_id: String,
        /// Optional historical version id for the left-hand paste.
        #[arg(long)]
        left_version: Option<u64>,
        /// Optional historical version id for the right-hand paste.
        #[arg(long)]
        right_version: Option<u64>,
    },
    /// Compare two paste refs and return a success exit code only when equal.
    Equal {
        /// Left-hand paste id.
        left_id: String,
        /// Right-hand paste id.
        right_id: String,
        /// Optional historical version id for the left-hand paste.
        #[arg(long)]
        left_version: Option<u64>,
        /// Optional historical version id for the right-hand paste.
        #[arg(long)]
        right_version: Option<u64>,
    },
    /// Restore a version, keeping the outgoing paste and history subject to retention.
    Restore {
        /// Paste id to restore.
        id: String,
        /// Historical version timestamp id in milliseconds.
        version_id_ms: u64,
    },
    /// Preview a destructive reset, or apply it with --yes.
    ResetHard {
        /// Paste id to reset.
        id: String,
        /// Historical version timestamp id in milliseconds.
        version_id_ms: u64,
        /// Apply the destructive reset. Omit to preview the snapshot removal count.
        #[arg(long)]
        yes: bool,
    },
    /// Create a new paste from a stored historical version.
    DuplicateVersion {
        /// Paste id whose historical version should be duplicated.
        id: String,
        /// Historical version timestamp id in milliseconds.
        version_id_ms: u64,
        /// Optional name for the duplicated paste.
        #[arg(short, long)]
        name: Option<String>,
    },
}

enum ApiCommand {
    New {
        file: Option<PathBuf>,
        recovery_dir: Option<PathBuf>,
        name: Option<String>,
    },
    Get {
        id: String,
    },
    List {
        limit: u16,
        all: bool,
    },
    Search {
        query: String,
        case_sensitive: Option<bool>,
    },
    SearchMeta {
        query: String,
        case_sensitive: Option<bool>,
    },
    Delete {
        id: String,
        yes: bool,
    },
    Versions {
        id: String,
        limit: usize,
    },
    GetVersion {
        id: String,
        version_id_ms: u64,
    },
    Diff {
        left_id: String,
        right_id: String,
        left_version: Option<u64>,
        right_version: Option<u64>,
    },
    Equal {
        left_id: String,
        right_id: String,
        left_version: Option<u64>,
        right_version: Option<u64>,
    },
    ApplyVersion {
        action: VersionAction,
        id: String,
        version_id_ms: u64,
    },
    DuplicateVersion {
        id: String,
        version_id_ms: u64,
        name: Option<String>,
    },
}

enum VersionAction {
    Restore,
    PreviewHardReset,
    HardReset,
}

fn case_sensitive_override(case_sensitive: bool, case_insensitive: bool) -> Option<bool> {
    if case_sensitive {
        Some(true)
    } else if case_insensitive {
        Some(false)
    } else {
        None
    }
}

fn classify_command(command: Commands) -> Result<ApiCommand, Shell> {
    match command {
        Commands::Completions { shell } => Err(shell),
        Commands::New {
            file,
            recovery_dir,
            name,
        } => Ok(ApiCommand::New {
            file,
            recovery_dir,
            name,
        }),
        Commands::Get { id } => Ok(ApiCommand::Get { id }),
        Commands::List { limit, all } => Ok(ApiCommand::List { limit, all }),
        Commands::Search {
            query,
            case_sensitive,
            case_insensitive,
        } => Ok(ApiCommand::Search {
            query,
            case_sensitive: case_sensitive_override(case_sensitive, case_insensitive),
        }),
        Commands::SearchMeta {
            query,
            case_sensitive,
            case_insensitive,
        } => Ok(ApiCommand::SearchMeta {
            query,
            case_sensitive: case_sensitive_override(case_sensitive, case_insensitive),
        }),
        Commands::Delete { id, yes } => Ok(ApiCommand::Delete { id, yes }),
        Commands::Versions { id, limit } => Ok(ApiCommand::Versions { id, limit }),
        Commands::GetVersion { id, version_id_ms } => {
            Ok(ApiCommand::GetVersion { id, version_id_ms })
        }
        Commands::Diff {
            left_id,
            right_id,
            left_version,
            right_version,
        } => Ok(ApiCommand::Diff {
            left_id,
            right_id,
            left_version,
            right_version,
        }),
        Commands::Equal {
            left_id,
            right_id,
            left_version,
            right_version,
        } => Ok(ApiCommand::Equal {
            left_id,
            right_id,
            left_version,
            right_version,
        }),
        Commands::Restore { id, version_id_ms } => Ok(ApiCommand::ApplyVersion {
            id,
            version_id_ms,
            action: VersionAction::Restore,
        }),
        Commands::ResetHard {
            id,
            version_id_ms,
            yes,
        } => Ok(ApiCommand::ApplyVersion {
            id,
            version_id_ms,
            action: if yes {
                VersionAction::HardReset
            } else {
                VersionAction::PreviewHardReset
            },
        }),
        Commands::DuplicateVersion {
            id,
            version_id_ms,
            name,
        } => Ok(ApiCommand::DuplicateVersion {
            id,
            version_id_ms,
            name,
        }),
    }
}

fn log_timing(timing: bool, label: &str, duration: Duration) {
    if timing {
        eprintln!(
            "[timing] {}: {:.1} ms",
            label,
            duration.as_secs_f64() * 1000.0
        );
    }
}

fn log_timing_parts(timing: bool, label: &str, request: Duration, parse: Option<Duration>) {
    if !timing {
        return;
    }
    if let Some(parse) = parse {
        let total = request + parse;
        eprintln!(
            "[timing] {}: request {:.1} ms, parse {:.1} ms, total {:.1} ms",
            label,
            request.as_secs_f64() * 1000.0,
            parse.as_secs_f64() * 1000.0,
            total.as_secs_f64() * 1000.0
        );
    } else {
        log_timing(timing, label, request);
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    match quiet_on_closed_stdout(run().await) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}

/// Treats a reader that closed stdout early (`lpaste get ID | head`) as a normal end of output.
///
/// Rust ignores SIGPIPE, so such writes fail with `BrokenPipe` instead of killing the process.
/// Every other error is returned unchanged.
fn quiet_on_closed_stdout(
    result: Result<(), Box<dyn std::error::Error>>,
) -> Result<(), Box<dyn std::error::Error>> {
    match result {
        Err(err)
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|err| err.kind() == io::ErrorKind::BrokenPipe) =>
        {
            Ok(())
        }
        result => result,
    }
}

/// Parses the command line, runs the requested command, and writes its output to stdout.
async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let Cli {
        server,
        no_discovery,
        json,
        timing,
        timeout,
        command,
    } = Cli::parse();

    let command = match classify_command(command) {
        Err(shell) => {
            let mut cmd = Cli::command();
            let name = cmd.get_name().to_string();
            let mut script = Vec::new();
            generate(shell, &mut cmd, name, &mut script);
            io::stdout().write_all(&script)?;
            return Ok(());
        }
        Ok(command) => command,
    };

    let connect = || {
        Connection::open(
            server,
            !no_discovery,
            Duration::from_secs(timeout.get()),
            timing,
        )
    };
    if let ApiCommand::New {
        file,
        recovery_dir,
        name,
    } = command
    {
        return new_paste::create(file, recovery_dir.as_deref(), name, json, timing, connect).await;
    }
    if let ApiCommand::Delete { id, yes: false } = &command {
        eprintln!("Delete would permanently remove paste {id} and its history. Rerun with --yes to apply.");
        std::process::exit(2);
    }
    let Connection {
        client,
        server,
        source,
    } = connect()?;

    let mut out = io::stdout();
    match command {
        ApiCommand::New { .. } => unreachable!("new handles stdin recovery before dispatch"),
        ApiCommand::Get { id } => {
            let endpoint = api_url_or_exit(&server, "Get", &["api", "paste", id.as_str()]);
            let request_start = Instant::now();
            let res = send_or_exit(client.get(endpoint), "Get", source, server.as_str()).await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Get").await;

            let parse_start = Instant::now();
            let paste: Value = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();

            log_timing_parts(timing, "get", request_elapsed, Some(parse_elapsed));
            let output = match format_get_output(&paste, json) {
                Ok(output) => output,
                Err(message) => {
                    eprintln!("Get failed: {}", message);
                    std::process::exit(1);
                }
            };
            writeln!(out, "{}", output)?;
        }
        ApiCommand::List { limit, all } => {
            let connection = Connection {
                client,
                server,
                source,
            };
            let output = listing::list(connection, limit, all, json, timing)
                .await
                .map_err(|message| format!("List failed: {message}"))?;
            if !output.is_empty() {
                writeln!(out, "{}", output)?;
            }
        }
        ApiCommand::Search {
            query,
            case_sensitive,
        } => {
            let endpoint = api_url_or_exit(&server, "Search", &["api", "search"]);
            let mut request = client.get(endpoint).query(&[("q", query.as_str())]);
            if let Some(case_sensitive) = case_sensitive {
                request = request.query(&[("case_sensitive", case_sensitive)]);
            }
            let request_start = Instant::now();
            let res = send_or_exit(request, "Search", source, server.as_str()).await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Search").await;

            let parse_start = Instant::now();
            let pastes: Vec<Value> = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();

            log_timing_parts(timing, "search", request_elapsed, Some(parse_elapsed));
            let output = match format_summary_output(&pastes, json) {
                Ok(output) => output,
                Err(message) => {
                    eprintln!("Search failed: {}", message);
                    std::process::exit(1);
                }
            };
            if !output.is_empty() {
                writeln!(out, "{}", output)?;
            }
        }
        ApiCommand::SearchMeta {
            query,
            case_sensitive,
        } => {
            let endpoint = api_url_or_exit(&server, "Search metadata", &["api", "search", "meta"]);
            let mut request = client.get(endpoint).query(&[("q", query.as_str())]);
            if let Some(case_sensitive) = case_sensitive {
                request = request.query(&[("case_sensitive", case_sensitive)]);
            }
            let request_start = Instant::now();
            let res = send_or_exit(request, "Search metadata", source, server.as_str()).await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Search metadata").await;

            let parse_start = Instant::now();
            let pastes: Vec<Value> = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();

            log_timing_parts(timing, "search-meta", request_elapsed, Some(parse_elapsed));
            let output = match format_summary_output(&pastes, json) {
                Ok(output) => output,
                Err(message) => {
                    eprintln!("Search metadata failed: {}", message);
                    std::process::exit(1);
                }
            };
            if !output.is_empty() {
                writeln!(out, "{}", output)?;
            }
        }
        ApiCommand::Delete { id, .. } => {
            let endpoint = api_url_or_exit(&server, "Delete", &["api", "paste", id.as_str()]);
            let request_start = Instant::now();
            let res =
                send_or_exit(client.delete(endpoint), "Delete", source, server.as_str()).await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Delete").await;
            let parse_start = Instant::now();
            let response: Value = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();
            log_timing_parts(timing, "delete", request_elapsed, Some(parse_elapsed));

            let output = match format_delete_output(&id, &response, json) {
                Ok(output) => output,
                Err(message) => {
                    eprintln!("Delete failed: {}", message);
                    std::process::exit(1);
                }
            };
            writeln!(out, "{}", output)?;
        }
        ApiCommand::Versions { id, limit } => {
            let endpoint = api_url_or_exit(
                &server,
                "Versions",
                &["api", "paste", id.as_str(), "versions"],
            );
            let request_start = Instant::now();
            let res = send_or_exit(
                client.get(endpoint).query(&[("limit", limit)]),
                "Versions",
                source,
                server.as_str(),
            )
            .await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Versions").await;

            let parse_start = Instant::now();
            let versions: Vec<Value> = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();
            log_timing_parts(timing, "versions", request_elapsed, Some(parse_elapsed));

            let output = match format_versions_output(&versions, json) {
                Ok(output) => output,
                Err(message) => {
                    eprintln!("Versions failed: {}", message);
                    std::process::exit(1);
                }
            };
            if !output.is_empty() {
                writeln!(out, "{}", output)?;
            }
        }
        ApiCommand::GetVersion { id, version_id_ms } => {
            let version_segment = version_id_ms.to_string();
            let endpoint = api_url_or_exit(
                &server,
                "Get version",
                &[
                    "api",
                    "paste",
                    id.as_str(),
                    "versions",
                    version_segment.as_str(),
                ],
            );
            let request_start = Instant::now();
            let res =
                send_or_exit(client.get(endpoint), "Get version", source, server.as_str()).await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Get version").await;

            let parse_start = Instant::now();
            let snapshot: Value = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();
            log_timing_parts(timing, "get-version", request_elapsed, Some(parse_elapsed));

            let output = match format_get_output(&snapshot, json) {
                Ok(output) => output,
                Err(message) => {
                    eprintln!("Get version failed: {}", message);
                    std::process::exit(1);
                }
            };
            writeln!(out, "{}", output)?;
        }
        ApiCommand::Diff {
            left_id,
            right_id,
            left_version,
            right_version,
        } => {
            let endpoint = api_url_or_exit(&server, "Diff", &["api", "diff"]);
            let body = DiffRequest {
                left: DiffRef {
                    paste_id: left_id,
                    version_id_ms: left_version,
                },
                right: DiffRef {
                    paste_id: right_id,
                    version_id_ms: right_version,
                },
            };
            let request_start = Instant::now();
            let res = send_or_exit(
                client.post(endpoint).json(&body),
                "Diff",
                source,
                server.as_str(),
            )
            .await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Diff").await;

            let parse_start = Instant::now();
            let diff: DiffResponse = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();
            log_timing_parts(timing, "diff", request_elapsed, Some(parse_elapsed));

            let output = match format_diff_output(diff, json) {
                Ok(output) => output,
                Err(message) => {
                    eprintln!("Diff failed: {}", message);
                    std::process::exit(1);
                }
            };
            if !output.is_empty() {
                writeln!(out, "{}", output)?;
            }
        }
        ApiCommand::Equal {
            left_id,
            right_id,
            left_version,
            right_version,
        } => {
            let endpoint = api_url_or_exit(&server, "Equal", &["api", "equal"]);
            let body = DiffRequest {
                left: DiffRef {
                    paste_id: left_id,
                    version_id_ms: left_version,
                },
                right: DiffRef {
                    paste_id: right_id,
                    version_id_ms: right_version,
                },
            };
            let request_start = Instant::now();
            let res = send_or_exit(
                client.post(endpoint).json(&body),
                "Equal",
                source,
                server.as_str(),
            )
            .await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Equal").await;

            let parse_start = Instant::now();
            let equal: EqualResponse = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();
            log_timing_parts(timing, "equal", request_elapsed, Some(parse_elapsed));
            let output = match format_equal_output(&equal, json) {
                Ok(output) => output,
                Err(message) => {
                    eprintln!("Equal failed: {}", message);
                    std::process::exit(1);
                }
            };
            // The exit status is this command's result, so a closed stdout must not change it.
            if let Err(err) = writeln!(out, "{}", output) {
                if err.kind() != io::ErrorKind::BrokenPipe {
                    return Err(err.into());
                }
            }
            std::process::exit(if equal.equal { 0 } else { 1 });
        }
        ApiCommand::ApplyVersion {
            id,
            version_id_ms,
            action,
        } => {
            let (route, label, verb) = match action {
                VersionAction::Restore => ("restore", "Restore", "Restored"),
                VersionAction::HardReset => ("reset-hard", "Reset hard", "Reset"),
                VersionAction::PreviewHardReset => ("reset-hard", "Reset hard preview", ""),
            };
            let version_segment = version_id_ms.to_string();
            let endpoint = api_url_or_exit(
                &server,
                label,
                &[
                    "api",
                    "paste",
                    id.as_str(),
                    "versions",
                    version_segment.as_str(),
                    route,
                ],
            );
            let request_start = Instant::now();
            let preview = matches!(action, VersionAction::PreviewHardReset);
            let request = if preview {
                client.get(endpoint)
            } else {
                client.post(endpoint)
            };
            let res = send_or_exit(request, label, source, server.as_str()).await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, label).await;

            let parse_start = Instant::now();
            let response: Value = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();
            let timing_label = if preview { "reset-hard preview" } else { route };
            log_timing_parts(timing, timing_label, request_elapsed, Some(parse_elapsed));

            if preview {
                let count = response["snapshots_to_remove"]
                    .as_u64()
                    .ok_or("Reset hard preview failed: response missing snapshot count")?;
                let output = if json {
                    let result = serde_json::json!({
                        "paste_id": id,
                        "version_id_ms": version_id_ms,
                        "snapshots_to_remove": count,
                        "archives_current_content": false,
                        "preview": true,
                        "requires_yes": true,
                    });
                    serde_json::to_string_pretty(&result)?
                } else {
                    format!(
                        "Preview for paste {id} at version {version_id_ms}.\n\
                         A hard reset would remove {count} snapshots from history, including the selected snapshot.\n\
                         The current content and language would be replaced without a recovery snapshot.\n\
                         The count may change if history changes. Rerun with --yes to apply."
                    )
                };
                // Preserve the preview status even if its reader closes stdout early.
                quiet_on_closed_stdout(
                    writeln!(out, "{output}")
                        .and_then(|()| out.flush())
                        .map_err(Into::into),
                )?;
                std::process::exit(2);
            }

            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&response)?)?;
            } else {
                writeln!(out, "{verb} paste {} to version {}.", id, version_id_ms)?;
            }
        }
        ApiCommand::DuplicateVersion {
            id,
            version_id_ms,
            name,
        } => {
            let version_segment = version_id_ms.to_string();
            let endpoint = api_url_or_exit(
                &server,
                "Duplicate version",
                &[
                    "api",
                    "paste",
                    id.as_str(),
                    "versions",
                    version_segment.as_str(),
                    "duplicate",
                ],
            );
            let body = serde_json::json!({ "name": name });
            let request_start = Instant::now();
            let res = send_or_exit(
                client.post(endpoint).json(&body),
                "Duplicate version",
                source,
                server.as_str(),
            )
            .await;
            let request_elapsed = request_start.elapsed();
            let res = ensure_success_or_exit(res, "Duplicate version").await;

            let parse_start = Instant::now();
            let paste: Value = res.json().await.map_err(request_error)?;
            let parse_elapsed = parse_start.elapsed();
            log_timing_parts(
                timing,
                "duplicate-version",
                request_elapsed,
                Some(parse_elapsed),
            );
            if json {
                writeln!(out, "{}", serde_json::to_string_pretty(&paste)?)?;
            } else {
                let Some((new_id, new_name)) = paste_id_and_name(&paste) else {
                    eprintln!("Duplicate version failed: response missing 'id' or 'name' field");
                    std::process::exit(1);
                };
                writeln!(out, "Created: {} ({})", new_name, new_id)?;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests;
