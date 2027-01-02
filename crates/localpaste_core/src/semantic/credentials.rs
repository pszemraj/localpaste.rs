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

/// Recognize credential names in mappings, headers and source identifiers.
/// Generic key and token components only match as conventional environment
/// suffixes or with a credential qualifier, keeping `pad_token_id` and `past_key_values` searchable.
///
/// # Arguments
/// - `name`: Identifier or field name without quotes.
/// - `environment`: Whether the surrounding expression explicitly sets an environment variable.
///
/// # Returns
/// Whether the field is likely to hold a credential.
pub(super) fn sensitive_name(name: &str, environment: bool) -> bool {
    // Treat apiKey, clientAPIKey and api-key like their underscore forms.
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
        key.push(if ch == '-' {
            '_'
        } else {
            ch.to_ascii_lowercase()
        });
        previous = ch;
    }
    if matches!(key.as_str(), "credential" | "credentials") {
        return true;
    }
    let suffix = key.rsplit('_').next().unwrap_or_default();
    // An OAuth accessTokenUrl points at the service that issues tokens.
    if matches!(suffix, "url" | "uri" | "endpoint") {
        return false;
    }
    if matches!(suffix, "password" | "secret")
        || (matches!(suffix, "key" | "token")
            && (environment || !name.bytes().any(|ch| ch.is_ascii_lowercase())))
    {
        return true;
    }
    // A credential pair can be followed by a qualifier such as an environment
    // or region name. Generic identifiers ending in _id or _values stay ordinary.
    let components = key.split('_');
    components
        .clone()
        .zip(components.skip(1))
        .any(|(qualifier, component)| match (qualifier, component) {
            // A bare password is sensitive, but password_policy and
            // password_min_length describe requirements for choosing one.
            (_, "password" | "secret") => matches!(
                qualifier,
                "access"
                    | "admin"
                    | "api"
                    | "app"
                    | "client"
                    | "database"
                    | "db"
                    | "service"
                    | "signing"
                    | "user"
                    | "webhook"
            ),
            (_, "key") => matches!(
                qualifier,
                "access"
                    | "api"
                    | "encryption"
                    | "license"
                    | "private"
                    | "secret"
                    | "signing"
                    | "ssh"
            ),
            (_, "token") => matches!(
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
                    | "service"
                    | "session"
                    | "slack"
                    | "wandb"
            ),
            _ => false,
        })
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
/// field or HTTP header that is likely to contain a credential.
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
        let mut value = line[prefix_start..].trim_start();
        if value.starts_with(['=', ':']) {
            continue;
        }
        let bracket = prefix.ends_with(']');
        let prefix = prefix.strip_suffix(']').unwrap_or(prefix).trim_end();
        let unquoted = prefix.trim_end_matches(['"', '\'']);
        let quoted_key = unquoted.len() != prefix.len();
        let prefix = unquoted;
        let key_start = prefix
            .trim_end_matches(|ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
            .len();
        let key = prefix[key_start..].trim_start_matches('-');
        // Config keys can start with a digit, unlike source identifiers.
        if key.is_empty() {
            continue;
        }
        let key_start = prefix.len() - key.len();
        let before = &line[..field_start + key_start];
        let context = before.trim_end_matches(['"', '\'']).trim_end();
        // Retain the field's full spelling for terms while recognizing
        // prefixed headers such as Proxy-Authorization.
        let suffix = key.rsplit('-').next().unwrap_or(key);
        if suffix.eq_ignore_ascii_case("authorization") && delimiter == ":" {
            let mut words = value.trim_start_matches(['"', '\'']).split_whitespace();
            if words.next().is_some_and(|scheme| {
                scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic")
            }) && words.next().is_some()
            {
                return Some((key, before, value));
            }
        }
        let field_prefix = prefix[..key_start].trim_end_matches(['"', '\'']).trim();
        let binding_prefix = matches!(
            field_prefix,
            "" | "let" | "let mut" | "const" | "var" | "export let" | "export const" | "export var"
        );
        let environment = export
            || (bracket
                && context.strip_suffix('[').is_some_and(|object| {
                    object
                        .trim_end()
                        .rsplit(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
                        .next()
                        .is_some_and(|name| matches!(name, "environ" | "env" | "ENV"))
                }));
        let auth_argument = ["key", "token"]
            .iter()
            .any(|name| key.eq_ignore_ascii_case(name))
            && calls.is_auth_argument(offset + field_start + key_start);
        let sensitive = sensitive_name(key, environment)
            || (suffix != key && sensitive_name(suffix, environment))
            || auth_argument;
        let token_field = key.eq_ignore_ascii_case("token") && (delimiter == ":" || binding_prefix);
        if !sensitive && !token_field {
            continue;
        }
        if delimiter == ":" {
            let field = field_prefix.is_empty()
                || context.ends_with(['{', ',', '['])
                || (field_start == 0 && field_prefix == "-")
                || before.strip_suffix(['"', '\'']).is_some_and(|command| {
                    matches!(
                        command.split_whitespace().next_back(),
                        Some("-H" | "--header")
                    )
                });
            // An '=' inside a collection, string or block scalar comment
            // cannot override a mapping's multiline boundary.
            if field && value_may_continue(line, value) {
                return Some((key, before, value));
            }
            // A type followed by '=' also identifies declarations with a
            // receiver or visibility qualifier, e.g. self.api_key or pub const.
            let annotation = (!quoted_key && !bracket && formats::is_assignment_key(key))
                .then(|| annotated_assignment_value(value))
                .flatten();
            if !field && (annotation.is_none() || (!sensitive && !binding_prefix)) {
                continue;
            }
            value = annotation.unwrap_or(value);
        }
        return Some((key, before, value));
    }
    None
}

/// Find the value after a source type annotation, excluding quoted mapping values.
fn annotated_assignment_value(value: &str) -> Option<&str> {
    // Quoted scalars can contain '=' themselves. A leading literal type
    // must close before the assignment, as in TypeScript literal unions.
    let rest = if value.starts_with(['\'', '"']) {
        formats::quoted_tail(value, true)?
    } else {
        value
    };
    let (annotation, rhs) = rest.split_once('=')?;
    if annotation
        .split_whitespace()
        .any(|word| word.starts_with('#'))
    {
        return None;
    }
    Some(rhs.trim_start())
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
    // Rust raw strings end at a quote with the same number of hashes.
    if let Some(raw) = value.strip_prefix('b').unwrap_or(value).strip_prefix('r') {
        if let Some((hashes, body)) = raw.split_once('"') {
            if !hashes.is_empty() && hashes.bytes().all(|ch| ch == b'#') {
                let tail = body
                    .match_indices('"')
                    .find_map(|(index, _)| body[index + 1..].strip_prefix(hashes));
                return string_tail_continues(line, tail);
            }
        }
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
            || value.starts_with("<<")
            || yaml_block_scalar(value);
    }
    string_tail_continues(line, formats::quoted_tail(value, true))
}

/// Check for an unfinished string, concatenation, or parallel assignment.
fn string_tail_continues(line: &str, tail: Option<&str>) -> bool {
    let Some(tail) = tail.map(str::trim_start) else {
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

/// Recognize a YAML literal or folded block, including indentation and chomping markers.
fn yaml_block_scalar(value: &str) -> bool {
    let Some(indicator) = value.split_whitespace().next() else {
        return false;
    };
    let Some(modifiers) = indicator.strip_prefix(['|', '>']) else {
        return false;
    };
    matches!(
        modifiers.as_bytes(),
        [] | [b'+' | b'-' | b'1'..=b'9'] | [b'+' | b'-', b'1'..=b'9'] | [b'1'..=b'9', b'+' | b'-']
    )
}

#[cfg(test)]
mod tests {
    use crate::semantic::{derive, PasteKind};

    #[test]
    fn credential_metadata_covers_config_headers_and_annotated_assignments() {
        for (language, expected_term, source) in [
            ("json", "api-key", r#"{"api-key": "syntheticcredential"}"#),
            ("toml", "2fa-password", r#"2fa-password = "syntheticcredential""#),
            ("shell", "proxy-authorization", "curl -H 'Proxy-Authorization: Bearer syntheticcredential' https://example.invalid"),
            ("markdown", "retainedregion", "# Deployment\n\n```yaml\napi_key: syntheticcredential # sample = (\nretainedregion: west\n```"),
            ("yaml", "us-east-1", "password_min_length: 12\npassword_policy: strict\nregion: us-east-1"),
            ("yaml", "client-secret", "api:\n  client-secret: syntheticcredential\n  region: west"),
            ("yaml", "client-secret", "- client-secret: syntheticcredential\n  region: west"),
            ("yaml", "api_key", "api_key: 'left=right\n  syntheticcredential'"),
            ("markdown", "api_key", "# Deployment\n\n```yaml\napi_key: >2- # format = folded\n  syntheticcredential\n  syntheticcredential\nregion: west\n```"),
            ("markdown", "api_key", "# Deployment\n\n```yaml\napi_key: >2- # example\n  syntheticcredential\n  syntheticcredential\nregion: west\n```"),
            ("markdown", "credentials", "# Deployment\n\n```yaml\ncredentials: [source=environment,\n  syntheticcredential]\n```"),
            ("shell", "x-api-key", "curl -H 'X-API-Key: syntheticcredential' https://example.invalid"),
            ("shell", "authorization", "curl -H 'Authorization: Basic syntheticcredential' https://example.invalid"),
            ("python", "api_key", "def configure():\n    api_key: str = (\n        'syntheticcredential'\n    )\n    return api_key"),
            ("python", "self.api_key", "class Settings:\n    def __init__(self):\n        self.api_key: str = 'syntheticcredential'"),
            ("rust", "api_key", "pub const API_KEY: &str = \"syntheticcredential\";"),
            ("rust", "api_key", "pub const API_KEY: &'static str = \"syntheticcredential\";"),
            ("rust", "private_key", "fn settings() {\n    let private_key = r#\"\nsyntheticcredential\n\"#;\n}"),
            ("rust", "coordinate_replication", "const API_KEY: &str = r##\"syntheticcredential\"##;\nfn coordinate_replication() {}"),
            ("typescript", "apikey", "export const apiKey: string =\n  'syntheticcredential';"),
            ("typescript", "apikey", "const apiKey: 'not-configured' | string = (\n  'syntheticcredential'\n);"),
            ("javascript", "apikey", "const obj = { auth: { apiKey: 'syntheticcredential' } };"),
            ("python", "openai_api_key_prod", "import os\nOPENAI_API_KEY_PROD = 'syntheticcredential'"),
            ("python", "api_key_east", "import os\napi_key_east = 'syntheticcredential'"),
            ("python", "github_token_read_only", "import os\nos.environ['GITHUB_TOKEN_READ_ONLY'] = 'syntheticcredential'"),
            ("python", "database_password_east", "def configure():\n    database_password_east = 'syntheticcredential'\n    return database_password_east"),
            ("shell", "openai_api_key_prod", "export OPENAI_API_KEY_PROD=syntheticcredential\ncargo build --locked --workspace"),
        ] {
            let derived = derive(source, Some(language));
            assert!(derived.terms.iter().any(|term| term == expected_term), "{source}: {derived:?}");
            assert!(
                derived.handle.iter().chain(&derived.terms).all(|part| {
                    !part.to_ascii_lowercase().contains("syntheticcredential")
                }),
                "{source}: {derived:?}"
            );
        }

        let source = "model.generate(pad_token_id=tokenizer.eos_token_id, past_key_values=cache)";
        let derived = derive(source, Some("python"));
        assert!(derived.terms.iter().any(|term| term == "pad_token_id"));
        assert!(derived.terms.iter().any(|term| term == "past_key_values"));

        let endpoints =
            r#"{"accessTokenUrl":"https://oauth.invalid","issuer":"https://issuer.invalid"}"#;
        let config = derive(endpoints, Some("json"));
        for host in ["oauth.invalid", "issuer.invalid"] {
            assert!(config.terms.iter().any(|term| term == host), "{config:?}");
        }
        let policy = "password_policy = 'minimum length required'";
        let code = derive(policy, Some("python"));
        assert_eq!(code.kind, PasteKind::Code);
    }
}
