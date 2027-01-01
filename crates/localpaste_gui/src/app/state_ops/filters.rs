//! Language normalization and export filename helpers.

pub(in crate::app) use crate::backend::collections::matches_active_filters;

/// Normalizes an optional language filter into canonical storage form.
///
/// # Returns
/// Canonical language filter string, or `None` when unset/blank.
pub(super) fn normalize_language_filter_value(value: Option<&str>) -> Option<String> {
    localpaste_core::models::paste::normalize_language_filter(value)
}

/// Maps canonical language labels to preferred export file extensions.
///
/// # Returns
/// Extension without leading dot, defaulting to `"txt"`.
pub(in crate::app) fn language_extension(language: Option<&str>) -> &'static str {
    localpaste_core::detection::preferred_extension(language)
}

/// Append the preferred extension, preserving a filename-like suffix for plain text.
///
/// # Arguments
/// - `name`: Current paste title.
/// - `extension`: Preferred suffix without the dot.
///
/// # Returns
/// A sanitized filename with the requested extension.
pub(in crate::app) fn export_filename(name: &str, extension: &str) -> String {
    let safe = sanitize_filename(name);
    if safe.rsplit_once('.').is_some_and(|(stem, ext)| {
        ext.eq_ignore_ascii_case(extension)
            || (extension == "txt"
                && !stem.is_empty()
                && ext.starts_with(|ch: char| ch.is_ascii_alphabetic())
                && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    }) {
        safe
    } else {
        format!("{safe}.{extension}")
    }
}

/// Sanitizes a filename candidate for cross-platform export compatibility.
///
/// # Returns
/// Safe filename with reserved characters replaced by `_`.
fn sanitize_filename(value: &str) -> String {
    let mut out: String = value
        .chars()
        .map(|ch| match ch {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '_',
            _ => ch,
        })
        .collect();
    out = out.trim().to_string();
    if out.is_empty() {
        "localpaste-export".to_string()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_extension_maps_known_and_unknown_languages() {
        assert_eq!(language_extension(Some("rust")), "rs");
        assert_eq!(language_extension(Some(" Python ")), "py");
        assert_eq!(language_extension(Some("csharp")), "cs");
        assert_eq!(language_extension(Some("bash")), "sh");
        assert_eq!(language_extension(Some("scss")), "scss");
        assert_eq!(language_extension(Some("unknown")), "txt");
        assert_eq!(language_extension(None), "txt");
    }

    #[test]
    fn sanitize_filename_replaces_reserved_chars_and_falls_back() {
        assert_eq!(sanitize_filename("bad<>:\"/\\|?*name"), "bad_________name");
        assert_eq!(sanitize_filename("   "), "localpaste-export");
        assert_eq!(export_filename("train.py", "py"), "train.py");
        assert_eq!(export_filename("train.PY", "py"), "train.PY");
        assert_eq!(export_filename("train.v2", "py"), "train.v2.py");
        assert_eq!(export_filename("train.py", "txt"), "train.py");
        assert_eq!(export_filename("Daily notes.md", "txt"), "Daily notes.md");
        assert_eq!(
            export_filename("llama-3.1 eval notes", "txt"),
            "llama-3.1 eval notes.txt"
        );
        assert_eq!(export_filename("training 1.2", "txt"), "training 1.2.txt");
        assert_eq!(export_filename("train", "txt"), "train.txt");
    }
}
