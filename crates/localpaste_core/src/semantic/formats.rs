//! Format and prose recognition for content that statistical detection can confuse.

use super::{commands, sample_prefix};

/// Match formats whose structure is enough to determine a stable language.
///
/// # Returns
/// A language label for recognized formats, or `None` for an inconclusive sample.
pub(crate) fn structured_format(content: &str) -> Option<&'static str> {
    if crate::detection::looks_like_json_lines(content) {
        return Some("jsonl");
    }
    let sample = super::sample_prefix(content);
    if dotenv_keys(sample, false).is_some() {
        return Some("dotenv");
    }
    if unified_diff(sample) {
        return Some("diff");
    }
    if aws_profile_keys(sample).is_some() {
        return Some("ini");
    }
    if restructured_text(sample) {
        return Some("rst");
    }
    if bibtex(sample) {
        return Some("bibtex");
    }
    if r_source(sample) {
        return Some("r");
    }
    json_container(content).map(|doc| {
        if doc.get("cells").is_some_and(serde_json::Value::is_array)
            && doc
                .get("nbformat")
                .is_some_and(serde_json::Value::is_number)
        {
            "ipynb"
        } else {
            "json"
        }
    })
}

/// Parse a complete object or array within the normal detection byte budget.
///
/// # Returns
/// A JSON container when its delimiters and contents are valid.
pub(super) fn json_container(content: &str) -> Option<serde_json::Value> {
    let trimmed = content.trim();
    if trimmed.len() > crate::text::TEXT_SAMPLE_MAX_BYTES || !trimmed.starts_with(['{', '[']) {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

/// Identify a model prompt template whose control tokens delimit the body.
///
/// # Returns
/// True when the trimmed body starts with a prompt opener and contains its closer.
pub(crate) fn looks_like_chat_template(content: &str) -> bool {
    let sample = sample_prefix(content);
    let sample = sample
        .strip_prefix("<s>")
        .or_else(|| sample.strip_prefix("<|begin_of_text|>"))
        .map_or(sample, str::trim_start);
    [
        ("<|im_start|>", "<|im_end|>"),
        ("<|start_header_id|>", "<|eot_id|>"),
        ("[INST]", "[/INST]"),
    ]
    .into_iter()
    .any(|(open, close)| {
        sample
            .strip_prefix(open)
            .is_some_and(|rest| rest.contains(close))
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
        let Some((key, value)) = assignment(line) else {
            return labeled.then(Vec::new);
        };
        let adjacent_assignment = line
            .strip_prefix(key)
            .is_some_and(|tail| tail.starts_with('='));
        if !labeled && !adjacent_assignment && !sensitive_key(key) {
            return None;
        }
        if (!labeled && commands::assignment_prefixed_command(line).is_some())
            || !dotenv_value(value, labeled)
        {
            return labeled.then(Vec::new);
        }
        // Ordinary assignment expressions can have the same shape. An
        // uppercase environment name or a credential name is stronger evidence.
        environment_name |= !key.bytes().any(|ch| ch.is_ascii_lowercase()) || sensitive_key(key);
        keys.push(key);
    }
    environment_name.then_some(keys)
}

/// Split an identifier assignment without interpreting the right-hand side.
fn assignment(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    let key = key.trim_end();
    is_assignment_key(key).then_some((key, value))
}

/// Whether a key is a complete environment-variable identifier.
///
/// # Returns
/// True when every byte is valid in an ASCII shell assignment name.
pub(super) fn is_assignment_key(key: &str) -> bool {
    key.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && key
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == b'_')
}

/// Names whose assignment values are likely to be credentials.
fn sensitive_key(key: &str) -> bool {
    key != "key"
        && key.split('_').any(|word| {
            ["key", "password", "secret", "token"]
                .iter()
                .any(|candidate| word.eq_ignore_ascii_case(candidate))
        })
        || key.eq_ignore_ascii_case("credential")
        || key.eq_ignore_ascii_case("credentials")
}

/// Names in an AWS shared credentials file, excluding profile headings and values.
///
/// # Returns
/// Keys from an INI-shaped body containing a profile and an AWS credential field.
pub(super) fn aws_profile_keys(sample: &str) -> Option<Vec<&str>> {
    let mut profile = false;
    let mut credentials = false;
    let mut keys = Vec::new();
    for line in sample.lines().map(str::trim) {
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        if line
            .strip_prefix('[')
            .and_then(|tail| tail.strip_suffix(']'))
            .is_some_and(|name| !name.trim().is_empty())
        {
            profile = true;
            continue;
        }
        if !profile {
            return None;
        }
        let (key, _) = assignment(line)?;
        credentials |= [
            "aws_access_key_id",
            "aws_secret_access_key",
            "aws_session_token",
        ]
        .iter()
        .any(|name| key.eq_ignore_ascii_case(name));
        keys.push(key);
    }
    credentials.then_some(keys)
}

/// Guard credential-bearing text even when it fails whole-file format recognition.
///
/// # Returns
/// Credential key names when the sample contains a sensitive assignment.
pub(super) fn credential_assignment_keys(sample: &str) -> Option<Vec<&str>> {
    let keys: Vec<_> = sample
        .lines()
        .flat_map(|line| credential_assignments(line).map(|(key, _)| key))
        .collect();
    (!keys.is_empty()).then_some(keys)
}

/// Find named credentials in shell prefixes or ordinary configuration assignments.
fn credential_assignments(line: &str) -> impl Iterator<Item = (&str, &str)> {
    let line = commands::strip_shell_prompt(line.trim());
    let line = line
        .strip_prefix("export ")
        .or_else(|| line.strip_prefix("set "))
        .unwrap_or(line)
        .trim_start();
    let mut shell = commands::shell_assignments(line)
        .filter_map(|(key, value, _)| sensitive_key(key).then_some((key, value)))
        .peekable();
    let mapping = shell
        .peek()
        .is_none()
        .then(|| credential_mapping(line))
        .flatten();
    shell.chain(mapping)
}

/// Split a dotenv-style or mapping-style credential without requiring valid quoting.
fn credential_mapping(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(['=', ':'])?;
    let key = key.trim_end().trim_matches(['"', '\'']);
    (is_assignment_key(key) && sensitive_key(key)).then_some((key, value))
}

/// Preserve independent source lines when a definition contains credential assignments.
///
/// # Returns
/// Source with sensitive values omitted. An open quoted value ends the metadata sample.
pub(super) fn redact_source_credentials(sample: &str) -> String {
    let mut redacted = String::with_capacity(sample.len());
    for line in sample.lines() {
        let mut assignments = credential_assignments(line).peekable();
        if assignments.peek().is_some() {
            let mut open_value = false;
            for (key, value) in assignments {
                redacted.push_str(key);
                redacted.push('\n');
                open_value |=
                    value.trim_start().starts_with(['"', '\'']) && !dotenv_value(value, true);
            }
            if open_value {
                break;
            }
        } else {
            redacted.push_str(line);
            redacted.push('\n');
        }
    }
    redacted
}

/// Allow unquoted spaces and a trailing comment.
fn dotenv_value(value: &str, labeled: bool) -> bool {
    let trimmed = value.trim_start();
    if trimmed.len() != value.len() && trimmed.starts_with('#') {
        return true;
    }
    let mut chars = trimmed.chars();
    let Some(quote @ ('"' | '\'')) = chars.next() else {
        if labeled {
            return true;
        }
        let value = trimmed
            .match_indices('#')
            .find(|(index, _)| trimmed[..*index].ends_with(char::is_whitespace))
            .map_or(trimmed, |(index, _)| &trimmed[..index]);
        return !value.contains([';', '{', '}', '(', ')', '&', '|', '<', '>']);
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

/// Recognize directives and hyperlink targets distinctive to reStructuredText.
fn restructured_text(sample: &str) -> bool {
    let mut paragraph_start = true;
    for line in sample.lines() {
        let trimmed = line.trim();
        if !rst_context_line(trimmed) {
            return false;
        }
        let markup = paragraph_start.then(|| line.strip_prefix(".. ")).flatten();
        paragraph_start = trimmed.is_empty();
        let Some(markup) = markup else {
            continue;
        };
        if let Some((name, _)) = markup.split_once("::") {
            if !name.is_empty()
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphabetic() || byte == b'-')
            {
                return true;
            }
        }
        if markup
            .strip_prefix('_')
            .and_then(|target| target.split_once(':'))
            .is_some_and(|(name, _)| !name.trim().is_empty())
        {
            return true;
        }
    }
    false
}

/// Check the surrounding body before treating an rST directive as document markup.
///
/// # Returns
/// False for Markdown headings and fences or an opening multiline source string.
#[cfg(any(feature = "magika", test))]
pub(crate) fn allows_restructured_text(content: &str) -> bool {
    let sample = sample_prefix(content);
    restructured_text(sample) || sample.lines().map(str::trim).all(rst_context_line)
}

/// Distinguish surrounding Markdown or a multiline literal from rST prose.
fn rst_context_line(line: &str) -> bool {
    !crate::models::paste::is_markdown_heading_line(line)
        && !line.starts_with("```")
        && !line.starts_with("~~~")
        && line.matches('`').count().is_multiple_of(2)
        && line.matches("\"\"\"").count().is_multiple_of(2)
        && line.matches("'''").count().is_multiple_of(2)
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
    let mut sample = sample_prefix(content);
    // A note can open with a compact list of parameter settings. Inspect the
    // prose after those settings without ignoring arbitrary program assignments.
    while let Some((line, rest)) = sample.split_once('\n') {
        if !numeric_settings_line(line) {
            break;
        }
        sample = rest.trim_start();
    }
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
        if line.contains(['{', '}']) || line.starts_with(['$', '<', '>', '@']) {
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

/// Spot comma-separated settings such as a learning rate and batch size.
fn numeric_settings_line(line: &str) -> bool {
    line.contains(',')
        && line.split(',').all(|field| {
            assignment(field.trim()).is_some_and(|(_, value)| value.trim().parse::<f64>().is_ok())
        })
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
