//! Identifies the platform default paste store.

use super::{expand_tilde, resolve_home_dir};
#[cfg(not(windows))]
use crate::db::{looks_like_legacy_sled_layout, tables::REDB_FILE_NAME};
#[cfg(not(windows))]
use std::os::unix::fs::MetadataExt;
#[cfg(not(windows))]
use std::path::Path;
use std::path::PathBuf;

/// Resolve the platform data directory regardless of any existing databases.
///
/// # Returns
/// The new default directory for this platform.
pub(super) fn persistent_store() -> PathBuf {
    let home = resolve_home_dir().unwrap_or_else(|| PathBuf::from("."));
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .filter(|path| !path.to_string_lossy().trim().is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".cache"))
            .join("localpaste/db")
    }
    #[cfg(target_os = "macos")]
    {
        home.join("Library/Application Support/io.github.pszemraj.localpaste/db")
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|dir| dir.is_absolute())
            .unwrap_or_else(|| home.join(".local/share"))
            .join("localpaste/db")
    }
}

#[cfg(not(windows))]
/// Recovery filename left next to the cache store after a successful move.
pub(super) const RECOVERY: &str = "data.redb.before-migration";

#[cfg(not(windows))]
/// Durable, validated destination copy while a default-store move is pending.
pub(super) const MIGRATION_COPY: &str = ".data.redb.migrating";

#[cfg(not(windows))]
/// Hard link that keeps the original cache file identifiable across a retry.
pub(super) const MIGRATION_SOURCE: &str = ".data.redb.migration-source";

#[cfg(not(windows))]
/// Inspect a staging name without following links.
///
/// # Returns
/// Metadata for a regular file, or `None` for an absent path.
///
/// # Errors
/// Rejects other file types and unreadable paths.
pub(super) fn migration_file(path: &Path) -> Result<Option<std::fs::Metadata>, String> {
    use std::io::ErrorKind;
    match path.symlink_metadata() {
        Ok(file) if file.is_file() => Ok(Some(file)),
        Ok(_) => Err(format!(
            "Expected a regular migration file at '{}'",
            path.display()
        )),
        Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Ok(None)
        }
        Err(err) => Err(format!("Cannot inspect '{}': {err}", path.display())),
    }
}

#[cfg(not(windows))]
/// Check whether a copy remains to be published or cleaned up.
///
/// # Arguments
/// - `target`: Destination database directory.
///
/// # Returns
/// Whether the staging file is present.
///
/// # Errors
/// Returns an error when the staging path cannot be inspected.
pub(super) fn has_staged_copy(target: &Path) -> Result<bool, crate::AppError> {
    migration_file(&target.join(MIGRATION_COPY))
        .map(|file| file.is_some())
        .map_err(crate::AppError::StorageMessage)
}

#[cfg(not(windows))]
/// Check whether two regular files are names for the same published copy.
///
/// # Arguments
/// - `staged`: Metadata captured for the staging name without following symlinks.
/// - `published`: Final database path.
///
/// # Returns
/// Whether the two names identify the same regular file.
pub(super) fn same_migration_file(staged: &std::fs::Metadata, published: &Path) -> bool {
    published.symlink_metadata().is_ok_and(|published| {
        staged.is_file()
            && published.is_file()
            && staged.dev() == published.dev()
            && staged.ino() == published.ino()
    })
}

#[cfg(not(windows))]
/// Locate the former non-Windows default.
///
/// # Returns
/// The legacy directory even if it has not been created.
pub(super) fn cache_store() -> PathBuf {
    resolve_home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".cache/localpaste/db")
}

#[cfg(not(windows))]
/// Check for an existing redb or legacy sled store.
///
/// # Arguments
/// - `dir`: Candidate database directory.
///
/// # Returns
/// Whether opening this location could affect existing data.
///
/// # Errors
/// Returns an error if the directory cannot be inspected.
pub(super) fn has_store(dir: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(dir.join(REDB_FILE_NAME)) {
        Ok(_) => return Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotADirectory => return Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Cannot inspect '{}': {e}", dir.display())),
    }
    if !dir
        .try_exists()
        .map_err(|e| format!("Cannot inspect '{}': {e}", dir.display()))?
    {
        return Ok(false);
    }
    looks_like_legacy_sled_layout(dir).map_err(|err| err.to_string())
}

/// Discovery is read-only. Only a writer starting the GUI or server can move a store.
///
/// # Returns
/// The sole existing store or the persistent directory for a fresh install.
///
/// # Errors
/// Fails on conflicting stores or inaccessible paths.
pub(super) fn default_db_path() -> Result<String, String> {
    // A read-only lookup can straddle source retirement or publication. Confirm
    // a conflict against a fresh view before reporting it to the user.
    select_default_store().or_else(|_| select_default_store())
}

#[cfg(not(windows))]
fn check_empty_directory(path: &Path) -> Result<(), String> {
    // Backup series use the canonical store location. Resolve the surviving
    // parent when a cache cleaner has removed the directory itself.
    for parent in path.ancestors() {
        if let Ok(mut dir) = parent.canonicalize() {
            dir.extend(path.strip_prefix(parent).map_err(|e| e.to_string())?.iter());
            return crate::db::check_for_missing_store(&dir).map_err(|e| e.to_string());
        }
        if parent.is_symlink() {
            return Err(format!(
                "Cannot resolve database link '{}'. Restore its target or set DB_PATH to your active store.",
                parent.display()
            ));
        }
    }
    crate::db::check_for_missing_store(&resolve_location(path)).map_err(|e| e.to_string())
}

fn select_default_store() -> Result<String, String> {
    let persistent = persistent_store();
    #[cfg(not(windows))]
    {
        let cached = cache_store();
        let staged = persistent.join(MIGRATION_COPY);
        let published = persistent.join(REDB_FILE_NAME);
        let source = cached.join(MIGRATION_SOURCE);
        let recovery = cached.join(RECOVERY);
        let copy = migration_file(&staged)?;
        let pin = migration_file(&source)?;
        let retired = migration_file(&recovery)?.is_some();
        let exists = has_store(&persistent)?;
        // This lookup also runs under the destination lock before migration.
        // A verified staged move may already have initialized its destination.
        if !exists && copy.is_none() && !retired {
            check_empty_directory(&persistent)?;
        }
        if exists {
            // A writer may have published and unlinked staging during discovery.
            if migration_file(&staged)?.is_some_and(|copy| !same_migration_file(&copy, &published))
            {
                return Err(format!(
                    "Found a LocalPaste database in '{}' and an unfinished migration at '{}'. Set DB_PATH to choose a store. Neither store was changed.",
                    persistent.display(), staged.display()
                ));
            }
            let canonical = |dir: &Path| {
                dir.canonicalize()
                    .map_err(|e| format!("Cannot resolve '{}': {e}", dir.display()))
            };
            if has_store(&cached)? && canonical(&cached)? != canonical(&persistent)? {
                let cache_information = cache_hint(&cached);
                return Err(format!(
                    "Found LocalPaste databases in the former cache '{}' and current data directory '{}'.{cache_information} Set DB_PATH to the store you want to open. Neither store was changed.",
                    cached.display(), persistent.display()));
            }
        } else if pin
            .as_ref()
            .is_some_and(|file| same_migration_file(file, &cached.join(REDB_FILE_NAME)))
            && !retired
        {
            return path_string(cached);
        } else if copy.is_some() {
            // Check retirement after checking the live file. Both names may change
            // during discovery, but the rename creates the recovery name atomically.
            if has_store(&cached)? || migration_file(&recovery)?.is_none() {
                return Err(format!(
                    "Found an unfinished migration at '{}' from '{}'. Copy the staged file to a separate directory as data.redb and set DB_PATH to the store you want to open. Neither store was changed.",
                    staged.display(), cached.display()
                ));
            }
        } else if pin.is_some() || retired {
            let backup = if retired { recovery } else { source };
            // The retired file predates all edits to the destination. Check for
            // newer backup evidence even when the cache still holds that file.
            let missing = check_empty_directory(&persistent)
                .err()
                .unwrap_or_else(|| format!("Database missing from '{}'.", persistent.display()));
            let cache = if has_store(&cached)? {
                format!(
                    " A separate cache store exists at '{}'.{}",
                    cached.display(),
                    cache_hint(&cached)
                )
            } else {
                String::new()
            };
            return Err(format!(
                "{missing}{cache} Check the previous machine, home directory, or XDG_DATA_HOME and set DB_PATH to your active store if it moved. Look for backups of the migrated store first. The migration recovery file at '{}' may be out of date. To inspect it, copy it to a separate directory as data.redb and set DB_PATH to that directory.",
                backup.display()
            ));
        } else if has_store(&cached)? {
            return path_string(cached);
        } else {
            // A missing cache database can look like a brand new installation.
            check_empty_directory(&cached)?;
        }
    }
    path_string(persistent)
}

#[cfg(unix)]
fn cache_hint(cache: &Path) -> &'static str {
    if cache_has_no_rows(cache) {
        " The former cache database is empty. An older LocalPaste may have recreated it after migration."
    } else {
        ""
    }
}

/// Describe a recreated cache only when redb can verify the contents read-only.
#[cfg(unix)]
fn cache_has_no_rows(cache: &Path) -> bool {
    use crate::db::tables::{
        DELETED_PASTES, DELETED_PASTE_VERSIONS_CONTENT, DELETED_PASTE_VERSIONS_META, FOLDERS,
        PASTES, PASTE_VERSIONS_CONTENT, PASTE_VERSIONS_META,
    };
    use redb::{ReadOnlyDatabase, ReadableDatabase, ReadableTableMetadata};

    // Busy, malformed, or unfamiliar databases remain ambiguous.
    std::panic::catch_unwind(|| -> Option<bool> {
        let db = ReadOnlyDatabase::open(cache.join(REDB_FILE_NAME)).ok()?;
        let read = db.begin_read().ok()?;
        Some(
            read.open_table(PASTES).ok()?.is_empty().ok()?
                && read.open_table(FOLDERS).ok()?.is_empty().ok()?
                && read.open_table(PASTE_VERSIONS_META).ok()?.is_empty().ok()?
                && read
                    .open_table(PASTE_VERSIONS_CONTENT)
                    .ok()?
                    .is_empty()
                    .ok()?
                && read.open_table(DELETED_PASTES).ok()?.is_empty().ok()?
                && read
                    .open_table(DELETED_PASTE_VERSIONS_META)
                    .ok()?
                    .is_empty()
                    .ok()?
                && read
                    .open_table(DELETED_PASTE_VERSIONS_CONTENT)
                    .ok()?
                    .is_empty()
                    .ok()?,
        )
    })
    .ok()
    .flatten()
    .unwrap_or(false)
}

/// Convert a database path without a lossy substitution.
///
/// # Arguments
/// - `path`: Path selected for discovery or startup.
///
/// # Returns
/// The path as a configuration string.
///
/// # Errors
/// Fails when the path contains invalid Unicode.
pub(super) fn path_string(path: PathBuf) -> Result<String, String> {
    path.into_os_string()
        .into_string()
        .map_err(|_| "Database directory must be valid Unicode".into())
}

/// Reports whether `db_path` names the platform default store.
///
/// Both paths are compared after `~` expansion, through symlinks when they
/// exist and as absolute paths otherwise, so spellings such as
/// `~/.local/share/localpaste/db/`, a relative path, or a symlink to the default
/// directory still count as the default store.
///
/// # Arguments
/// - `db_path`: Database directory path, for example a resolved `DB_PATH`.
///
/// # Returns
/// `true` when `db_path` resolves to the same location as the default path.
pub fn is_default_db_path(db_path: &str) -> bool {
    default_db_path().is_ok_and(|default| {
        resolve_location(&PathBuf::from(expand_tilde(db_path.to_owned())))
            == resolve_location(&PathBuf::from(default))
    })
}

/// Reports whether `db_path` names a current or former platform data directory.
///
/// Both locations remain protected when default-store selection would fail due
/// to a migration conflict.
///
/// # Returns
/// True when the resolved location belongs to a platform store.
pub fn is_platform_store_path(db_path: &str) -> bool {
    let location = resolve_location(&PathBuf::from(expand_tilde(db_path.to_owned())));
    if location == resolve_location(&persistent_store()) {
        return true;
    }
    #[cfg(not(windows))]
    {
        location == resolve_location(&cache_store())
    }
    #[cfg(windows)]
    {
        false
    }
}

/// Resolves `db_path` to the location that store comparisons use.
///
/// # Returns
/// The canonical path when `db_path` exists, otherwise its absolute form.
fn resolve_location(path: &std::path::Path) -> PathBuf {
    std::fs::canonicalize(path)
        .or_else(|_| std::path::absolute(path))
        .unwrap_or_else(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::{default_db_path, is_default_db_path, is_platform_store_path};
    use crate::config::db_path_from_env_or_default;
    use crate::env::{env_lock, EnvGuard};
    use std::path::{Path, PathBuf};

    /// Runs `run` with the default store pointed into a fresh temp home.
    fn with_temp_default_store(run: impl FnOnce(&Path, PathBuf)) {
        let _lock = env_lock().lock().expect("env lock");
        let home = tempfile::tempdir().expect("temp home");
        let home_str = home.path().to_str().expect("home path");
        let _home = EnvGuard::set("HOME", home_str);
        let _local_app_data = EnvGuard::set("LOCALAPPDATA", home_str);
        let _db_path = EnvGuard::remove("DB_PATH");
        let _xdg = EnvGuard::remove("XDG_DATA_HOME");
        let default = PathBuf::from(default_db_path().unwrap());
        assert!(default.starts_with(home.path()), "{}", default.display());
        run(home.path(), default);
    }

    #[test]
    fn default_store_matches_unset_db_path_and_trailing_separator() {
        with_temp_default_store(|home, default| {
            let default_str = default.to_str().expect("default path");
            assert!(is_default_db_path(&db_path_from_env_or_default().unwrap()));
            assert!(is_default_db_path(default_str));
            let trailing = format!("{default_str}{}", std::path::MAIN_SEPARATOR);
            assert!(is_default_db_path(&trailing));

            let other = home.join("other-db");
            assert!(!is_default_db_path(other.to_str().expect("other path")));
            assert!(!is_default_db_path("db"));
        });
    }

    #[cfg(unix)]
    #[test]
    fn default_store_matches_tilde_relative_and_symlinked_spellings() {
        with_temp_default_store(|home, default| {
            let relative_home = default.strip_prefix(home).unwrap().display();
            assert!(is_default_db_path(&format!("~/{relative_home}/")));

            std::fs::create_dir_all(&default).expect("create default store dir");
            let alias = home.join("alias-db");
            std::os::unix::fs::symlink(&default, &alias).expect("symlink");
            assert!(is_default_db_path(alias.to_str().expect("alias path")));
            assert!(is_platform_store_path(alias.to_str().expect("alias path")));

            // Walk up from the test's working directory to `/`, then down to the store.
            let cwd = std::env::current_dir().expect("cwd");
            let mut relative = PathBuf::new();
            for _ in cwd.components().skip(1) {
                relative.push("..");
            }
            relative.push(default.strip_prefix("/").expect("absolute default"));
            assert!(relative.is_relative());
            assert!(is_default_db_path(
                relative.to_str().expect("relative path")
            ));

            let sibling = home.join(".cache").join("localpaste").join("db-copy");
            std::fs::create_dir_all(&sibling).expect("create sibling dir");
            assert!(!is_default_db_path(sibling.to_str().expect("sibling path")));
        });
    }

    #[cfg(not(windows))]
    #[test]
    fn platform_store_path_protects_both_directories_when_selection_fails() {
        with_temp_default_store(|home, default| {
            let cache = home.join(".cache/localpaste/db");
            for store in [&default, &cache] {
                std::fs::create_dir_all(store).expect("create store directory");
                std::fs::write(store.join(crate::db::tables::REDB_FILE_NAME), b"fixture")
                    .expect("write test marker");
            }
            assert!(default_db_path().is_err());
            assert!(is_platform_store_path(
                default.to_str().expect("default path")
            ));
            assert!(is_platform_store_path("~/.cache/localpaste/db"));
            assert!(!is_platform_store_path("scratch-db"));
        });
    }
}
