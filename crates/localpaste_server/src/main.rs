//! Headless API server entrypoint.

use anyhow::Context;
use localpaste_core::{
    constants::MAX_PASTE_VERSION_RETENTION_LIMIT, DEFAULT_MAX_PASTE_SIZE,
    DEFAULT_PASTE_VERSION_RETENTION_LIMIT, DEFAULT_PORT,
};
use localpaste_server::{config::Config, serve_router, AppState};
use std::env::VarError;
use std::net::SocketAddr;
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct CliFlags {
    help: bool,
    backup: bool,
}

fn parse_cli_flags(args: &[String]) -> anyhow::Result<CliFlags> {
    let mut flags = CliFlags::default();
    for arg in args.iter().skip(1) {
        match arg.as_str() {
            "--help" => flags.help = true,
            "--backup" => flags.backup = true,
            value if value.starts_with('-') => {
                anyhow::bail!(
                    "Unknown option: '{}'. Use --help to see supported options.",
                    value
                );
            }
            value => {
                anyhow::bail!(
                    "Unexpected positional argument: '{}'. Use --help to see supported options.",
                    value
                );
            }
        }
    }
    Ok(flags)
}

fn runs_maintenance_mode(flags: CliFlags) -> bool {
    flags.backup
}

/// Resolve the headless listener, rejecting malformed or disallowed overrides.
fn strict_bind_address(port: u16, allow_public_access: bool) -> anyhow::Result<SocketAddr> {
    let raw = match std::env::var("BIND") {
        Ok(raw) => raw,
        Err(VarError::NotPresent) => return Ok(SocketAddr::from(([127, 0, 0, 1], port))),
        Err(VarError::NotUnicode(_)) => anyhow::bail!("BIND must be valid Unicode"),
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        anyhow::bail!("BIND is set but empty");
    }
    let parsed: SocketAddr = trimmed
        .parse()
        .map_err(|err| anyhow::anyhow!("Invalid BIND='{}': {}", raw, err))?;
    if !allow_public_access && !parsed.ip().is_loopback() {
        anyhow::bail!(
            "BIND='{}' requires ALLOW_PUBLIC_ACCESS=1 for non-loopback addresses",
            raw
        );
    }
    Ok(parsed)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "localpaste=info,tower_http=warn".into()),
        )
        .with(tracing_subscriber::fmt::layer())
        .init();

    let args: Vec<String> = std::env::args().collect();
    let cli_flags = parse_cli_flags(&args)?;

    if cli_flags.help {
        print_help();
        return Ok(());
    }

    let mut config = Config::from_env_strict().map_err(anyhow::Error::msg)?;
    if runs_maintenance_mode(cli_flags) {
        return run_backup(&config);
    }

    let allow_public =
        localpaste_server::config::parse_bool_env_strict("ALLOW_PUBLIC_ACCESS", false)
            .map_err(anyhow::Error::msg)?;
    let bind_addr = strict_bind_address(config.port, allow_public)?;
    // A rejected listener must leave storage and existing backups alone.
    let listener = tokio::net::TcpListener::bind(bind_addr)
        .await
        .with_context(|| format!("Could not bind to {bind_addr}"))?;

    let database = config.open_runtime_database()?;
    localpaste_core::detection::prewarm();

    let state = AppState::new(config, database);

    if allow_public {
        tracing::warn!("Public access enabled - server will accept requests from any origin");
    }

    if !bind_addr.ip().is_loopback() {
        tracing::warn!(
            "Binding to non-localhost address: {} - ensure proper security measures are in place",
            bind_addr
        );
    }

    let actual_addr = listener.local_addr().unwrap_or(bind_addr);
    tracing::info!("LocalPaste running at http://{}", actual_addr);

    let serve_result = serve_router(listener, state, allow_public, shutdown_signal()).await;

    serve_result?;

    Ok(())
}

fn print_help() {
    println!(
        "LocalPaste Server

Usage: localpaste [OPTIONS]

Options:
  --backup    Write a consistent snapshot of data.redb and exit.
              Stop the GUI or server using the store first.
  --help      Show this help message

Environment variables:
  DB_PATH          Database directory (default: platform data directory)
  PORT             Port on 127.0.0.1 (default: {DEFAULT_PORT}, 0 for a free port)
  BIND             Override the listener with an IP and port, e.g. 127.0.0.1:3055
  ALLOW_PUBLIC_ACCESS
                   Allow non-loopback listeners and any browser origin (default: false).
                   Anyone who can reach the API can read and change pastes.
  MAX_PASTE_SIZE   Maximum UTF-8 content size in bytes (default: {DEFAULT_MAX_PASTE_SIZE})
  LOCALPASTE_SEARCH_CASE_SENSITIVE
                   Match case by default in searches (default: false)

Version history:
  LOCALPASTE_VERSION_INTERVAL_SECS
                   Minimum seconds between ordinary snapshots. Unset groups small
                   edits for five minutes and archives larger replacements immediately.
                   Zero archives each distinct nonempty outgoing body.
  LOCALPASTE_PASTE_VERSION_INTERVAL_SECS
                   Legacy fallback when LOCALPASTE_VERSION_INTERVAL_SECS is unset
  LOCALPASTE_VERSION_RETENTION_LIMIT
                   Snapshots per paste, 1 to {MAX_PASTE_VERSION_RETENTION_LIMIT} (default: {DEFAULT_PASTE_VERSION_RETENTION_LIMIT}).
                   Lowering this limit can prune history on the next update.

Database backups:
  AUTO_BACKUP      Back up an existing store on startup (default: false)
  LOCALPASTE_BACKUP_DIR
                   Base directory for backups (default: database directory)
  LOCALPASTE_BACKUP_RETENTION_LIMIT
                   Managed backups per store (positive count, default: unlimited)

Use true/false or 1/0 for switches.
Invalid listener or history settings stop server startup.
A failed automatic backup logs a warning and allows startup.
The offline --backup command ignores BIND and ALLOW_PUBLIC_ACCESS."
    );
}

fn run_backup(config: &Config) -> anyhow::Result<()> {
    if let Some(backup_path) = config.backup_database()? {
        println!("Database backed up to: {}", backup_path);
    } else {
        anyhow::bail!(
            "No database file exists at '{}'. Check DB_PATH before running a backup.",
            std::path::Path::new(&config.db_path)
                .join(localpaste_server::db::tables::REDB_FILE_NAME)
                .display(),
        );
    }
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("failed to install Ctrl+C handler");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("failed to install signal handler")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
}

#[cfg(test)]
mod tests {
    use super::{
        parse_cli_flags, run_backup, runs_maintenance_mode, strict_bind_address, CliFlags,
    };
    use localpaste_core::env::{env_lock, EnvGuard};
    use tempfile::TempDir;

    #[test]
    fn parse_cli_flags_rejects_unknown_and_positional_arguments() {
        let cases = [
            (
                vec!["localpaste".to_string(), "--force-unlock".to_string()],
                "Unknown option",
            ),
            (
                vec!["localpaste".to_string(), "backup".to_string()],
                "Unexpected positional argument",
            ),
        ];

        for (args, expected_fragment) in cases {
            let err = parse_cli_flags(&args).expect_err("invalid args should be rejected");
            assert!(err.to_string().contains(expected_fragment));
        }
    }

    #[test]
    fn parse_cli_flags_accepts_supported_options() {
        let args = vec!["localpaste".to_string(), "--backup".to_string()];
        let flags = parse_cli_flags(&args).expect("known options should parse");
        assert_eq!(
            flags,
            CliFlags {
                help: false,
                backup: true,
            }
        );
    }

    #[test]
    fn maintenance_flags_enable_maintenance_mode() {
        let backup_only = CliFlags {
            backup: true,
            ..CliFlags::default()
        };
        let none = CliFlags::default();
        assert!(runs_maintenance_mode(backup_only));
        assert!(!runs_maintenance_mode(none));
    }

    #[test]
    #[cfg(unix)]
    fn startup_backup_includes_resumed_migration_but_skips_new_store() {
        use localpaste_core::{models::paste::Paste, Config, Database};
        use std::{fs, path::PathBuf};

        let _lock = env_lock().lock().unwrap();
        let home = TempDir::new().unwrap();
        let _home = EnvGuard::set("HOME", home.path().to_str().unwrap());
        let _data = EnvGuard::set("XDG_DATA_HOME", home.path().to_str().unwrap());
        let _db = EnvGuard::remove("DB_PATH");
        let _auto = EnvGuard::set("AUTO_BACKUP", "true");
        let _dir = EnvGuard::remove("LOCALPASTE_BACKUP_DIR");
        let _retention = EnvGuard::remove("LOCALPASTE_BACKUP_RETENTION_LIMIT");
        let mut config = Config::from_env_strict().unwrap();
        let target = PathBuf::from(&config.db_path);
        assert!(target.starts_with(home.path()));
        let backups = || {
            fs::read_dir(&target)
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| {
                    path.file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("data.redb.backup.")
                })
                .collect::<Vec<_>>()
        };
        let db = config.open_runtime_database().unwrap();
        assert!(backups().is_empty());
        let paste = Paste::new("before migration".into(), "kept".into());
        db.pastes.create(&paste).unwrap();
        drop(db);
        let cache = home.path().join(".cache/localpaste/db");
        fs::create_dir_all(&cache).unwrap();
        let staged = target.join(".data.redb.migrating");
        fs::rename(target.join("data.redb"), &staged).unwrap();
        fs::copy(&staged, cache.join("data.redb.before-migration")).unwrap();

        let mut config = Config::from_env_strict().unwrap();
        drop(config.open_runtime_database().unwrap());
        let snapshots = backups();
        assert_eq!(snapshots.len(), 1);
        let restored = home.path().join("restored");
        fs::create_dir(&restored).unwrap();
        fs::copy(&snapshots[0], restored.join("data.redb")).unwrap();
        let db = Database::new(restored.to_str().unwrap()).unwrap();
        assert_eq!(
            db.pastes.get(&paste.id).unwrap().unwrap().content,
            paste.content
        );
    }

    #[test]
    fn run_backup_fails_when_data_file_is_missing() {
        let temp_dir = TempDir::new().expect("temp dir");
        let db_dir = temp_dir.path().join("db");
        std::fs::create_dir_all(&db_dir).expect("create db dir");
        let config = localpaste_server::Config {
            db_path: db_dir.to_string_lossy().to_string(),
            port: 3055,
            max_paste_size: 1024 * 1024,
            auto_save_interval: 500,
            auto_backup: false,
            search_case_sensitive: false,
        };

        let error = run_backup(&config).expect_err("missing database must fail a backup");
        assert!(error.to_string().contains(&config.db_path));

        let db_file = db_dir.join(localpaste_server::db::tables::REDB_FILE_NAME);
        assert!(
            !db_file.exists(),
            "backup mode must not create '{}' when no database exists",
            localpaste_server::db::tables::REDB_FILE_NAME
        );
        let entries = std::fs::read_dir(&db_dir)
            .expect("read db dir")
            .collect::<Result<Vec<_>, std::io::Error>>()
            .expect("collect dir entries");
        assert!(
            entries.is_empty(),
            "backup mode should not create files in an empty db directory"
        );
    }

    #[test]
    fn run_backup_errors_when_legacy_sled_layout_is_detected() {
        let temp_dir = TempDir::new().expect("temp dir");
        let db_dir = temp_dir.path().join("legacy-db");
        std::fs::create_dir_all(&db_dir).expect("create db dir");
        std::fs::write(db_dir.join("pastes"), b"legacy").expect("seed legacy marker");
        let config = localpaste_server::Config {
            db_path: db_dir.to_string_lossy().to_string(),
            port: 3055,
            max_paste_size: 1024 * 1024,
            auto_save_interval: 500,
            auto_backup: false,
            search_case_sensitive: false,
        };

        let err = run_backup(&config).expect_err("legacy layout should fail in backup mode");
        let message = err.to_string();
        assert!(
            message.contains("legacy sled"),
            "error should mention legacy sled detection: {}",
            message
        );
        assert!(
            message.contains(localpaste_server::db::tables::REDB_FILE_NAME),
            "error should mention missing redb file: {}",
            message
        );
    }

    #[test]
    fn strict_bind_address_rejects_invalid_and_non_loopback_without_public_access() {
        let _lock = env_lock().lock().expect("env lock");

        let _bind = EnvGuard::set("BIND", "not-an-addr");
        let err = strict_bind_address(0, false).expect_err("invalid bind should fail");
        assert!(err.to_string().contains("Invalid BIND"));
        drop(_bind);

        let _bind = EnvGuard::set("BIND", "0.0.0.0:38411");
        let err = strict_bind_address(0, false).expect_err("non-loopback bind should fail");
        assert!(err.to_string().contains("ALLOW_PUBLIC_ACCESS=1"));

        let addr =
            strict_bind_address(0, true).expect("public access should allow non-loopback bind");
        assert_eq!(addr.to_string(), "0.0.0.0:38411");
    }
}
