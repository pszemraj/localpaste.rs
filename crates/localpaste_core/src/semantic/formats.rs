//! Format and prose recognition for content that statistical detection can confuse.

use super::{commands, sample_prefix};

/// Match formats whose structure is enough to determine a stable language.
///
/// # Returns
/// A language label for recognized formats, or `None` for an inconclusive sample.
pub(crate) fn structured_format(content: &str) -> Option<&'static str> {
    let sample = super::sample_prefix(content);
    if dotenv_keys(sample, false).is_some() {
        return Some("dotenv");
    }
    if unified_diff(sample) {
        return Some("diff");
    }
    if bibtex(sample) {
        return Some("bibtex");
    }
    if r_source(sample) {
        return Some("r");
    }
    if sample.starts_with('{')
        && sample.contains("\"cells\"")
        && sample.contains("\"nbformat\"")
        && serde_json::from_str::<serde_json::Value>(sample).is_ok_and(|doc| {
            doc.get("cells").is_some_and(serde_json::Value::is_array)
                && doc
                    .get("nbformat")
                    .is_some_and(serde_json::Value::is_number)
        })
    {
        return Some("ipynb");
    }
    None
}

/// Identify a model prompt template even when its control tokens resemble code.
///
/// # Returns
/// True when matching prompt delimiters occur in order.
pub(crate) fn contains_chat_template_delimiter(content: &str) -> bool {
    let sample = super::sample_prefix(content);
    [
        ("<|im_start|>", "<|im_end|>"),
        ("<|start_header_id|>", "<|eot_id|>"),
        ("[INST]", "[/INST]"),
    ]
    .into_iter()
    .any(|(open, close)| {
        sample
            .split_once(open)
            .is_some_and(|(_, rest)| rest.contains(close))
    })
}

/// Get dotenv keys without retaining values in derived metadata.
///
/// # Arguments
/// - `sample`: Bounded body to inspect.
/// - `labeled`: An existing dotenv label also permits lowercase keys. Keep
///   metadata empty on incomplete input instead of indexing the whole body.
///
/// # Returns
/// Names in source order, or `None` for an unrecognized, unlabeled sample.
pub(super) fn dotenv_keys(sample: &str, labeled: bool) -> Option<Vec<&str>> {
    let mut keys = Vec::new();
    let mut environment_name = labeled;
    for line in sample.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return labeled.then(Vec::new);
        };
        if !key.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
            || !key
                .bytes()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
            || !dotenv_value(value)
        {
            return labeled.then(Vec::new);
        }
        // Ordinary assignment expressions can have the same shape. An
        // uppercase environment name or a credential name is stronger evidence.
        environment_name |= !key.bytes().any(|ch| ch.is_ascii_lowercase())
            || key.split('_').any(|word| {
                ["key", "password", "secret", "token"]
                    .iter()
                    .any(|candidate| word.eq_ignore_ascii_case(candidate))
            });
        keys.push(key);
    }
    environment_name.then_some(keys)
}

/// Allow a single value and an optional comment. A hash inside quotes is
/// data, while extra words after the value can be a shell invocation.
fn dotenv_value(value: &str) -> bool {
    let trimmed = value.trim_start();
    if trimmed.len() != value.len() && trimmed.starts_with('#') {
        return true;
    }
    let mut chars = trimmed.chars();
    let Some(quote @ ('"' | '\'')) = chars.next() else {
        return trimmed
            .split_once(char::is_whitespace)
            .is_none_or(|(_, rest)| rest.trim_start().starts_with('#'));
    };
    while let Some(ch) = chars.next() {
        if ch == '\\' && quote == '"' {
            chars.next();
        } else if ch == quote {
            let rest = chars.as_str().trim_start();
            return rest.is_empty() || rest.starts_with('#');
        }
    }
    false
}

/// Recognize paired file headers followed by a unified hunk.
fn unified_diff(sample: &str) -> bool {
    let mut lines = sample.lines().peekable();
    while let Some(line) = lines.next() {
        if line.starts_with("--- ") && lines.next_if(|line| line.starts_with("+++ ")).is_some() {
            return lines
                .next()
                .is_some_and(|line| line.starts_with("@@ -") && line.contains(" +"));
        }
    }
    false
}

/// Recognize a bibliography entry with a citation key and named fields.
fn bibtex(sample: &str) -> bool {
    let Some((entry_type, fields)) = sample
        .strip_prefix('@')
        .and_then(|body| body.split_once('{'))
    else {
        return false;
    };
    let Some((key, fields)) = fields.split_once(',') else {
        return false;
    };
    [
        "article",
        "book",
        "inproceedings",
        "misc",
        "phdthesis",
        "techreport",
        "unpublished",
    ]
    .iter()
    .any(|kind| entry_type.eq_ignore_ascii_case(kind))
        && !key.is_empty()
        && !key.contains(char::is_whitespace)
        && fields
            .lines()
            .any(|line| line.trim_start().starts_with("title") && line.contains('='))
}

/// Require an R assignment together with a distinctive language construct.
fn r_source(sample: &str) -> bool {
    let mut assignments = 0;
    let mut idiom = false;
    for line in sample
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#'))
    {
        if line.split_once("<-").is_some_and(|(name, value)| {
            let name = name.trim_end();
            name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '.')
                && name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'.'))
                && !value.trim().is_empty()
        }) {
            assignments += 1;
        }
        idiom |= line.starts_with("library(")
            || line.starts_with("require(")
            || line.contains("<- function(")
            || line.contains("<- data.frame(")
            || line.contains("<- c(");
    }
    assignments > 0 && idiom
}

/// Identify a prose body with grammatical lines and sentence punctuation.
///
/// Distinctive source shapes take priority. Incidental keywords embedded in
/// paragraphs do not support inferring a programming language.
///
/// # Returns
/// True when grammatical lines and sentence endings support a prose classification.
pub(crate) fn has_prose_body(content: &str) -> bool {
    let sample = sample_prefix(content);
    if !looks_like_prose(sample) {
        return false;
    }
    let mut lines = 0;
    let mut grammatical = 0;
    let mut sentence = false;
    for line in sample
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
    {
        if line.contains(['{', '}', '=']) || line.starts_with(['$', '<', '>', '@']) {
            return false;
        }
        lines += 1;
        grammatical += usize::from(
            line.split_whitespace().take(5).count() >= 5 && commands::has_prose_grammar(line),
        );
        sentence |= line.ends_with(['.', '?', '!']);
    }
    sentence && grammatical > 0 && grammatical * 2 >= lines
}

/// Returns whether untyped text resembles prose rather than a compact data blob.
///
/// Require several words and mostly letters; compact tokens and symbol-heavy
/// snippets have too little evidence to become documents without a language hint.
///
/// # Returns
/// True for a sample with enough words and letters to suggest prose.
pub(super) fn looks_like_prose(sample: &str) -> bool {
    if looks_like_delimited_records(sample) || looks_like_hex_blob(sample) {
        return false;
    }
    let first_line = sample
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .unwrap_or_default();
    if commands::has_unlisted_command_syntax(first_line) {
        return false;
    }
    let words = sample
        .split_whitespace()
        .filter(|token| {
            let word = token.trim_matches(|ch: char| !ch.is_alphabetic());
            !word.is_empty()
                && word
                    .chars()
                    .all(|ch| ch.is_alphabetic() || matches!(ch, '\'' | '’' | '-'))
        })
        .count();
    let mut letters = 0usize;
    let mut symbols = 0usize;
    let mut total = 0usize;
    for ch in sample.chars().filter(|ch| !ch.is_whitespace()) {
        total += 1;
        letters += usize::from(ch.is_alphabetic());
        symbols += usize::from(!ch.is_alphanumeric());
    }
    words >= 3 && letters * 100 >= total * 70 && symbols * 100 <= total * 20
}

/// Returns whether multiple non-empty rows share a common delimited-record shape.
///
/// # Returns
/// True for repeated fields with consistent separators and record-like values.
pub(super) fn looks_like_delimited_records(sample: &str) -> bool {
    let rows: Vec<&str> = sample
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let [first, _, ..] = rows.as_slice() else {
        return false;
    };
    [',', '\t', ';'].iter().any(|delimiter| {
        let count = first.matches(*delimiter).count();
        if count == 0
            || rows
                .iter()
                .any(|row| row.matches(*delimiter).count() != count)
        {
            return false;
        }
        // Commas and semicolons are common in prose. Compact/quoted fields or
        // numeric data distinguish record rows from punctuated sentences.
        *delimiter == '\t'
            || rows.iter().all(|row| {
                row.split(*delimiter).all(|field| {
                    let field = field.trim();
                    !field.contains(char::is_whitespace)
                        || (field.starts_with('"') && field.ends_with('"'))
                })
            })
            || rows.iter().any(|row| {
                row.split(*delimiter)
                    .any(|field| field.trim().parse::<f64>().is_ok())
            })
    })
}

/// Returns whether text is a long whitespace-separated hexadecimal blob.
fn looks_like_hex_blob(sample: &str) -> bool {
    let compact: String = sample
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();
    let hex = compact.strip_prefix("0x").unwrap_or(compact.as_str());
    hex.len() >= 16 && hex.chars().all(|ch| ch.is_ascii_hexdigit())
}
