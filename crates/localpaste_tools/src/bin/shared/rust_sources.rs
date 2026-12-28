//! Filesystem traversal and display paths shared by the Rust source checks.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

/// Collect regular Rust source files without descending into the named directories.
///
/// # Arguments
/// - `root`: File or directory to inspect.
/// - `excluded_dirs`: Directory names to skip at every depth.
///
/// # Returns
/// Source paths sorted by native path order.
///
/// # Errors
/// Returns a diagnostic with the failed traversal path on I/O failure.
pub(super) fn collect_rust_files(
    root: &Path,
    excluded_dirs: &[&str],
) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for entry in WalkDir::new(root).into_iter().filter_entry(|entry| {
        !entry.file_type().is_dir()
            || !excluded_dirs
                .iter()
                .any(|name| entry.file_name() == OsStr::new(name))
    }) {
        let entry = entry.map_err(|err| err.to_string())?;
        if entry.file_type().is_file() && entry.path().extension() == Some(OsStr::new("rs")) {
            files.push(entry.into_path());
        }
    }
    files.sort();
    Ok(files)
}

/// Render a source path with forward slashes.
///
/// # Returns
/// A platform-independent display path.
pub(super) fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
