//! Value omission for recognized credential syntax in derived metadata.

use super::{
    commands, extract_config_handle, extract_terms, formats, sample_prefix,
    synthesize_handle_from_terms, truncate_chars, DerivedMeta, PasteKind, MAX_HANDLE_CHARS,
};
use std::borrow::Cow;

/// A bounded sample with credential values removed and their names retained.
pub(super) struct CredentialSample<'a> {
    /// Source text with credential-bearing values omitted.
    pub(super) text: Cow<'a, str>,
    /// Recognized credential names in source order.
    keys: Vec<&'a str>,
    /// A credential-led shell or assignment snippet can contain more values
    /// than the first sensitive field on a line.
    starts_with_assignments: bool,
}

impl CredentialSample<'_> {
    /// Preserve key-only metadata when a config or leading assignment can
    /// contain additional values outside the recognized credential field.
    ///
    /// # Arguments
    /// - `sample`: The original bounded body.
    /// - `kind`: Kind determined before redaction.
    /// - `has_definition`: A recognized source definition keeps source metadata.
    ///
    /// # Returns
    /// A key-only projection for credential or export assignments, or `None`.
    pub(super) fn assignment_metadata(
        &self,
        sample: &str,
        kind: PasteKind,
        has_definition: bool,
    ) -> Option<DerivedMeta> {
        let exports;
        let mut config_handle = None;
        let keys = if self.keys.is_empty() {
            exports = formats::export_keys(sample)?;
            &exports
        } else {
            if has_definition {
                return None;
            }
            // A mapping such as "name: token=…" can retain both names.
            config_handle = extract_config_handle(&self.text).filter(|handle| {
                handle
                    .split_once(' ')
                    .is_some_and(|(_, key)| self.keys.contains(&key))
            });
            if !self.starts_with_assignments && kind != PasteKind::Config && config_handle.is_none()
            {
                return None;
            }
            &self.keys
        };

        let terms = extract_terms(&keys.join(" "), None);
        let handle = commands::extract_command_handle(sample)
            .filter(|handle| {
                handle.split_once(' ').is_some_and(|(command, key)| {
                    matches!(command, "set" | "export") && keys.contains(&key)
                })
            })
            .or(config_handle)
            .map(|handle| truncate_chars(&handle, MAX_HANDLE_CHARS))
            .or_else(|| synthesize_handle_from_terms(&terms));
        Some(DerivedMeta {
            kind,
            handle,
            terms,
        })
    }
}

/// Match credential suffixes in environment and source identifiers. Matching
/// arbitrary components would include `pad_token_id` and `past_key_values`.
///
/// # Returns
/// Whether the name alone is strong evidence of a credential assignment.
pub(super) fn sensitive_name(name: &str) -> bool {
    if !name.bytes().any(|ch| ch.is_ascii_lowercase())
        && matches!(name.rsplit('_').next(), Some("KEY" | "TOKEN"))
    {
        return true;
    }
    // Treat apiKey and clientAPIKey like api_key and client_api_key.
    let mut key = String::with_capacity(name.len());
    let mut previous = '_';
    let mut chars = name.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch.is_ascii_uppercase()
            && (previous.is_ascii_lowercase()
                || (previous.is_ascii_uppercase()
                    && chars.peek().is_some_and(char::is_ascii_lowercase)))
        {
            key.push('_');
        }
        key.push(ch.to_ascii_lowercase());
        previous = ch;
    }
    if matches!(
        key.as_str(),
        "credential" | "credentials" | "password" | "secret" | "aws_access_key_id"
    ) {
        return true;
    }
    let Some((prefix, suffix)) = key.rsplit_once('_') else {
        return false;
    };
    let qualifier = prefix.rsplit('_').next().unwrap_or(prefix);
    match suffix {
        "password" | "secret" => true,
        "key" => matches!(
            qualifier,
            "access" | "api" | "encryption" | "license" | "private" | "secret" | "signing" | "ssh"
        ),
        "token" => matches!(
            qualifier,
            "access"
                | "api"
                | "auth"
                | "bearer"
                | "csrf"
                | "gh"
                | "github"
                | "gitlab"
                | "hf"
                | "huggingface"
                | "npm"
                | "oauth"
                | "pypi"
                | "refresh"
                | "security"
                | "session"
                | "slack"
                | "wandb"
        ),
        _ => false,
    }
}

/// Redact the rest of a credential-bearing line. Stop at a possible multiline
/// value, where the following lines cannot safely be treated as source.
///
/// # Arguments
/// - `content`: Whole paste, used to recognize a standalone fence.
/// - `sample`: Bounded leading text, used for ordinary paste bodies.
///
/// # Returns
/// The recognized credential keys and source text with their values omitted.
///
/// # Panics
/// Line offsets must be valid UTF-8 boundaries. They are calculated from the
/// lengths of consecutive lines in the input.
pub(super) fn redact<'a>(content: &'a str, sample: &'a str) -> CredentialSample<'a> {
    let inspected = if sample.starts_with("```") || sample.starts_with("~~~") {
        crate::detection::standalone_fenced_block(content)
            .map_or(sample, |(_, body)| sample_prefix(body))
    } else {
        sample
    };
    let mut redacted = None::<String>;
    let mut keys = Vec::new();
    let mut starts_with_assignments = false;
    let mut calls = CallContext::new(inspected);
    for (offset, line) in line_offsets(inspected) {
        if let Some((key, before, value)) = credential_field(line, offset, &mut calls) {
            if redacted.is_none() {
                let leading = commands::strip_shell_prompt(line.trim_start()).trim_start();
                starts_with_assignments = inspected[..offset].trim().is_empty()
                    && ((!inspected.contains('\n') && formats::assignment(leading).is_some())
                        || leading
                            .split_whitespace()
                            .next()
                            .is_some_and(|part| matches!(part, "export" | "set")));
            }
            let text = redacted.get_or_insert_with(|| inspected[..offset].to_owned());
            keys.push(key);
            text.push_str(before);
            text.push_str(key);
            text.push('\n');
            if value_may_continue(line, value) {
                break;
            }
        } else if let Some(text) = &mut redacted {
            text.push_str(line);
        }
    }
    CredentialSample {
        text: redacted.map_or(Cow::Borrowed(sample), Cow::Owned),
        keys,
        starts_with_assignments,
    }
}

/// Return line starts while preserving original line endings in clean text.
fn line_offsets(sample: &str) -> impl Iterator<Item = (usize, &str)> {
    sample.split_inclusive('\n').scan(0, |offset, line| {
        let start = *offset;
        *offset += line.len();
        Some((start, line))
    })
}

/// Locate an assignment, named argument, environment subscript, mapping
/// field or bearer header that is likely to contain a credential.
fn credential_field<'a>(
    line: &'a str,
    offset: usize,
    calls: &mut CallContext<'_>,
) -> Option<(&'a str, &'a str, &'a str)> {
    let mut prefix_start = 0;
    let export = commands::strip_shell_prompt(line.trim_start())
        .split_whitespace()
        .next()
        .is_some_and(|command| matches!(command, "export" | "set"));
    for (separator, delimiter) in line.match_indices(['=', ':']) {
        let field_start = prefix_start;
        let prefix = line[prefix_start..separator].trim_end();
        prefix_start = separator + 1;
        let value = line[prefix_start..].trim_start();
        if value.starts_with(['=', ':']) {
            continue;
        }
        let bracket = prefix.ends_with(']');
        let prefix = prefix.strip_suffix(']').unwrap_or(prefix).trim_end();
        let prefix = prefix.trim_end_matches(['"', '\'']);
        let key_start = prefix
            .trim_end_matches(|ch: char| ch.is_ascii_alphanumeric() || ch == '_')
            .len();
        let key = &prefix[key_start..];
        if !formats::is_assignment_key(key) {
            continue;
        }
        let before = &line[..field_start + key_start];
        let context = before.trim_end_matches(['"', '\'']).trim_end();
        if key.eq_ignore_ascii_case("authorization") && delimiter == ":" {
            let mut words = value.trim_start_matches(['"', '\'']).split_whitespace();
            if words
                .next()
                .is_some_and(|scheme| scheme.eq_ignore_ascii_case("bearer"))
                && words.next().is_some()
            {
                return Some((key, before, value));
            }
        }
        let field_prefix = prefix[..key_start].trim_end_matches(['"', '\'']).trim();
        if delimiter == ":" && !field_prefix.is_empty() && !context.ends_with(['{', ',', '[']) {
            continue;
        }
        let environment = export
            || (bracket
                && context.strip_suffix('[').is_some_and(|object| {
                    object
                        .trim_end()
                        .rsplit(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                        .next()
                        .is_some_and(|name| matches!(name, "environ" | "env" | "ENV"))
                }));
        let environment_name = environment
            && key.rsplit('_').next().is_some_and(|word| {
                ["token", "key"]
                    .iter()
                    .any(|suffix| word.eq_ignore_ascii_case(suffix))
            });
        let auth_argument = ["key", "token"]
            .iter()
            .any(|name| key.eq_ignore_ascii_case(name))
            && calls.is_auth_argument(offset + field_start + key_start);
        let token_field = key.eq_ignore_ascii_case("token")
            && (delimiter == ":" || matches!(field_prefix, "" | "let" | "const" | "var"));
        if sensitive_name(key) || environment_name || auth_argument || token_field {
            return Some((key, before, value));
        }
    }
    None
}

/// Track nesting across lines, scanning the bounded sample only as far as
/// needed for each potential named argument.
struct CallContext<'a> {
    source: &'a str,
    chars: std::iter::Peekable<std::str::CharIndices<'a>>,
    auth_calls: Vec<bool>,
    quote: Option<char>,
    escape: bool,
    comment: bool,
}

impl<'a> CallContext<'a> {
    /// Start scanning the sample as argument names are encountered.
    fn new(source: &'a str) -> Self {
        Self {
            source,
            chars: source.char_indices().peekable(),
            auth_calls: Vec::new(),
            quote: None,
            escape: false,
            comment: false,
        }
    }

    /// Bare `key` and `token` are ordinary parameter names. Treat them
    /// as credentials when the enclosing call names an authentication action.
    fn is_auth_argument(&mut self, end: usize) -> bool {
        while let Some((offset, ch)) = self.chars.next_if(|(offset, _)| *offset < end) {
            if ch == '\n' {
                self.comment = false;
                self.quote = None;
                self.escape = false;
            } else if self.comment {
                continue;
            } else if self.escape {
                self.escape = false;
            } else if let Some(quote) = self.quote {
                if ch == '\\' {
                    self.escape = true;
                } else if ch == quote {
                    self.quote = None;
                }
            } else if matches!(ch, '"' | '\'') {
                self.quote = Some(ch);
            } else if !self.auth_calls.is_empty()
                && (ch == '#' || self.source[offset..].starts_with("//"))
            {
                self.comment = true;
            } else if ch == '(' {
                let function = self.source[..offset]
                    .trim_end()
                    .rsplit(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                    .next();
                self.auth_calls.push(function.is_some_and(|function| {
                    ["login", "authenticate", "auth", "set_api_key"]
                        .iter()
                        .any(|name| function.eq_ignore_ascii_case(name))
                }));
            } else if ch == ')' {
                self.auth_calls.pop();
            }
        }
        self.quote.is_none() && self.auth_calls.last() == Some(&true)
    }
}

/// A comma can finish a named argument or separate multiple values assigned
/// in parallel. In the latter case the credential can still follow.
fn value_may_continue(line: &str, value: &str) -> bool {
    if value.is_empty() || line.trim_end().ends_with('\\') {
        return true;
    }
    let prefix = value.trim_start_matches(['r', 'R', 'b', 'B', 'f', 'F', 'u', 'U']);
    let value = if prefix.starts_with(['"', '\'']) && value.len() - prefix.len() <= 2 {
        prefix
    } else {
        value
    };
    if !value.starts_with(['"', '\'']) {
        return value.starts_with(['(', '{', '[', '`'])
            || value.starts_with("$(")
            || value.starts_with("<<");
    }
    let Some(tail) = formats::quoted_tail(value, true).map(str::trim_start) else {
        return true;
    };
    if tail.is_empty() || tail.starts_with('#') {
        return false;
    }
    if tail.starts_with(',') && formats::assignment(line.trim_start()).is_none() {
        return true;
    }
    !tail
        .strip_prefix([',', ';', ')', '}', ']'])
        .is_some_and(|rest| {
            let rest = rest.trim_start();
            rest.is_empty() || rest.starts_with('#') || rest.starts_with("//")
        })
}
