//! Source recognition when line comments dominate a short sample.

use crate::semantic::{has_prose_body, sample_prefix};

/// Resolve the uncommented portion of a snippet when its comment syntax
/// agrees with the inferred language. A note with a code fence, blockquote,
/// or unmarked prose still uses the normal document checks.
///
/// # Returns
/// The source language when the remaining lines provide a recognized code shape.
pub(crate) fn commented_source_language(content: &str) -> Option<String> {
    let sample = sample_prefix(content);
    let first = sample.lines().map(str::trim_start).find(|line| {
        ["//", "--", "#"]
            .iter()
            .any(|marker| line.starts_with(marker))
    })?;
    let (marker, languages): (&str, &[&str]) = if first.starts_with("//") {
        (
            "//",
            &[
                "c",
                "cpp",
                "cs",
                "dart",
                "go",
                "java",
                "javascript",
                "kotlin",
                "php",
                "rust",
                "swift",
                "typescript",
                "zig",
            ],
        )
    } else if first.starts_with("--") {
        ("--", &["lua", "sql"])
    } else if first.starts_with('#') {
        ("#", &["perl", "powershell", "python", "r", "ruby", "shell"])
    } else {
        return None;
    };
    let body: Vec<_> = sample
        .lines()
        .filter(|line| {
            let line = line.trim();
            !line.is_empty() && !line.starts_with(marker)
        })
        .collect();
    if body.is_empty()
        || body.iter().any(|line| {
            let line = line.trim_start();
            line.starts_with("~~~")
                || line.starts_with("```")
                || line.starts_with("> ")
                || has_prose_body(line)
        })
        || !body.iter().any(|line| line.contains(['(', '=', ';', '{']))
    {
        return None;
    }
    let source = body.join("\n");
    if has_prose_body(&source) {
        return None;
    }
    super::detect_heuristically(&source, true)
        .filter(|language| {
            languages.contains(&language.as_str())
                && (language != "python" || !super::heuristic::has_python_document_wrapper(sample))
        })
        .or_else(|| commented_call_hint(marker, &body).map(str::to_owned))
}

/// A complete Python print call or JavaScript console call can stand alone
/// between comments and still provide a language hint.
fn commented_call_hint(marker: &str, lines: &[&str]) -> Option<&'static str> {
    let [line] = lines else {
        return None;
    };
    let line = line.trim();
    match marker {
        "#" if line.starts_with("print(") && line.ends_with(')') => Some("python"),
        "//" if line.starts_with("console.")
            && line.contains('(')
            && line.trim_end_matches(';').ends_with(')') =>
        {
            Some("javascript")
        }
        _ => None,
    }
}
