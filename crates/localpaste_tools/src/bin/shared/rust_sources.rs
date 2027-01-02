//! Filesystem traversal and display paths shared by the Rust source checks.

use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
};
use walkdir::WalkDir;

/// # Returns
/// The working directory for reports and the absolute root to scan.
///
/// # Errors
/// Returns an error when the current directory is unavailable or the requested root is not a directory.
pub(super) fn resolve_scan_root(root: &Path) -> Result<(PathBuf, PathBuf), String> {
    let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
    let directory = cwd.join(root);
    if !directory.exists() {
        return Err(format!(
            "scan root does not exist: {}",
            normalize_path(root)
        ));
    }
    if !directory.is_dir() {
        return Err(format!(
            "scan root must be a directory: {}",
            normalize_path(root)
        ));
    }
    Ok((cwd, directory))
}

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
/// Returns a diagnostic if traversal fails or the scan contains no Rust files.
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
    if files.is_empty() {
        return Err(format!(
            "no Rust source files found under {}",
            root.display()
        ));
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_scan_with_no_eligible_source_files() {
        let temp = tempfile::tempdir().expect("temp directory");
        let root = temp.path();
        let fixtures = root.join("excluded");
        std::fs::create_dir(&fixtures).expect("excluded directory");
        std::fs::write(fixtures.join("fixture.rs"), "fn fixture() {}").expect("Rust fixture");
        std::fs::write(root.join("README.md"), "# Outline").expect("non-Rust file");
        assert!(resolve_scan_root(&root.join("missing"))
            .unwrap_err()
            .contains("does not exist"));
        assert!(resolve_scan_root(&root.join("README.md"))
            .unwrap_err()
            .contains("must be a directory"));
        assert_eq!(resolve_scan_root(root).unwrap().1, root);
        let error = collect_rust_files(root, &["excluded"]).expect_err("empty selection must fail");
        assert!(error.contains("no Rust source files found"));
        assert_eq!(collect_rust_files(root, &[]).unwrap().len(), 1);
    }
}
