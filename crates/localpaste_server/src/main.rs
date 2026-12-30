//! Headless API server entrypoint.

use anyhow::Context;
use localpaste_core::DEFAULT_PORT;
use localpaste_server::{config::Config, db::backup::BackupManager, serve_router, AppState};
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

/// Open the selected store and take its configured startup backup.
fn open_server_database(config: &mut Config) -> anyhow::Result<localpaste_server::Database> {
    let (database, db_exists_before_open) = config.open_database_with_status()?;
    if config.auto_backup && db_exists_before_open {
        let result = BackupManager::from_env(&config.db_path)
            .and_then(|manager| manager.create_backup(database.db.as_ref()));
        if let Err(err) = result {
            tracing::warn!("Failed to create auto-backup: {}", err);
        }
    }
    Ok(database)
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

    let database = open_server_database(&mut config)?;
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
    println!("LocalPaste Server\n");
    println!("Usage: localpaste [OPTIONS]\n");
    println!("Options:");
    println!("  --backup          Create a backup of the database");
    println!("  --help            Show this help message");
    println!("\nEnvironment variables:");
    println!("  DB_PATH           Database directory (default: platform data directory)");
    println!(
        "  PORT              Server port (default: {})",
        DEFAULT_PORT
    );
    println!("  MAX_PASTE_SIZE    Maximum paste size in bytes (default: 10MB)");
    println!(
        "  LOCALPASTE_VERSION_INTERVAL_SECS  Min seconds between saved historical snapshots (default: 300, must be >= 1)"
    );
    println!(
        "  LOCALPASTE_PASTE_VERSION_INTERVAL_SECS  Legacy fallback for LOCALPASTE_VERSION_INTERVAL_SECS"
    );
    println!(
        "  AUTO_BACKUP       Create backup at startup when DB already exists (1/0/true/false)"
    );
    println!("  LOCALPASTE_BACKUP_DIR  Base directory for backups (default: database directory)");
    println!(
        "  LOCALPASTE_BACKUP_RETENTION_LIMIT  Maximum backups per store (positive count, default: unlimited)"
    );
    println!(
        "  LOCALPASTE_SEARCH_CASE_SENSITIVE  Preserve case when matching default search queries (1/0/true/false)"
    );
    println!("  ALLOW_PUBLIC_ACCESS  Allow CORS from any origin");
    println!(
        "  BIND              Override bind address (e.g. 0.0.0.0:{})",
        DEFAULT_PORT
    );
    println!("  (malformed env values fail startup instead of silently defaulting)");
    println!("\nSide effects:");
    println!("  --backup          Writes a consistent backup copy of data.redb");
}

fn run_backup(config: &Config) -> anyhow::Result<()> {
    if let Some(backup_path) = config.backup_database()? {
        println!("Database backed up to: {}", backup_path);
    } else {
        println!("No existing database to backup");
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
        let db = super::open_server_database(&mut config).unwrap();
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
        drop(super::open_server_database(&mut config).unwrap());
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
    fn run_backup_skips_when_data_file_is_missing() {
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

        run_backup(&config).expect("backup mode should succeed when db file is missing");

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
