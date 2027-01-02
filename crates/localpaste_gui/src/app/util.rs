//! Small UI helpers for labels and word selection.

/// Formats a count with its noun in the matching grammatical number.
///
/// # Arguments
/// - `count`: Number of items.
/// - `singular`: Noun phrase used when `count` is one.
/// - `plural`: Noun phrase used for every other count, including zero.
///
/// # Returns
/// Text such as `1 snapshot` or `3 snapshots`.
pub(super) fn count_label(count: usize, singular: &str, plural: &str) -> String {
    format!("{count} {}", if count == 1 { singular } else { plural })
}

/// Formats the language label shown for a paste in list rows.
///
/// The sidebar, paste picker, and Diff candidates share this so a paste reads
/// the same in every list, including the large-buffer plain-rendering rule.
///
/// # Arguments
/// - `paste`: Metadata row being listed.
///
/// # Returns
/// User-facing language label such as `rust`, `auto`, or `plain`.
pub(super) fn paste_list_language_label(paste: &crate::backend::PasteSummary) -> String {
    display_language_label(
        paste.language.as_deref(),
        false,
        paste.content_len >= super::HIGHLIGHT_PLAIN_THRESHOLD,
    )
}

/// Formats the language label shown in the UI, falling back to auto/plain.
///
/// # Arguments
/// - `language`: Optional detected or manually selected language label.
/// - `is_manual`: Whether language was manually pinned by the user.
/// - `is_large`: Whether current content is above plain-render threshold.
///
/// # Returns
/// User-facing language label for headers and list rows.
pub(super) fn display_language_label(
    language: Option<&str>,
    is_manual: bool,
    is_large: bool,
) -> String {
    if is_large {
        return "plain".to_string();
    }
    let Some(raw) = language else {
        return if is_manual {
            "plain".to_string()
        } else {
            "auto".to_string()
        };
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return if is_manual {
            "plain".to_string()
        } else {
            "auto".to_string()
        };
    }
    let lowered = trimmed.to_ascii_lowercase();
    match lowered.as_str() {
        "plaintext" | "plain" | "text" | "txt" => "plain".to_string(),
        _ => trimmed.to_string(),
    }
}

/// Formats clipboard/export content as a fenced code block.
///
/// # Arguments
/// - `content`: Text body to wrap.
/// - `language`: Optional code-fence language hint.
///
/// # Returns
/// Markdown fenced-code representation. A body that already ends with a line
/// break closes on the next line, so the block gains no trailing blank line.
pub(super) fn format_fenced_code_block(content: &str, language: Option<&str>) -> String {
    let lang = language.unwrap_or("text");
    let fence_len = content
        .split(|ch| ch != '`')
        .map(str::len)
        .max()
        .unwrap_or_default()
        .max(2)
        + 1;
    let fence = "`".repeat(fence_len);
    let break_before_fence = if content.ends_with('\n') { "" } else { "\n" };
    format!("{fence}{lang}\n{content}{break_before_fence}{fence}")
}

/// Formats selected text as a Markdown link when the clipboard holds one web URL.
///
/// # Arguments
/// - `selection`: Selected editor text to retain as the link label.
/// - `clipboard`: Clipboard text containing a single HTTP(S) URL.
///
/// # Returns
/// A link retaining the original URL spelling, or `None` for ordinary pasted text,
/// for multiline or whitespace-only selections, or when selecting a URL,
/// which the paste replaces in full. When creating a link, whitespace and line
/// breaks at either end of the selection (including a triple-clicked line's
/// newline) stay outside the link.
///
/// # Panics
/// Code-span offsets come from ASCII backtick matches and the trimmed edges from
/// `str::trim_*`, so slices are always on UTF-8 boundaries.
pub(super) fn format_markdown_link(selection: &str, clipboard: &str) -> Option<String> {
    let destination = web_url(clipboard)?;
    // Existing URLs use ordinary replacement, including any selected edge
    // whitespace or newline. `web_url` trims for recognition only; returning
    // None leaves the full selection to Paste, without nesting a new link.
    if web_url(selection).is_some() {
        return None;
    }
    let label = selection.trim();
    if label.is_empty() || label.contains(['\r', '\n']) {
        return None;
    }
    let lead = &selection[..selection.len() - selection.trim_start().len()];
    let trail = &selection[selection.trim_end().len()..];
    // Only equal-length backtick runs delimit code spans. Index their next
    // matches once so many unmatched runs cannot cause repeated suffix scans.
    let mut ticks: Vec<(usize, usize)> = Vec::new();
    for (offset, _) in label.match_indices('`') {
        match ticks.last_mut() {
            Some((_, end)) if *end == offset => *end += 1,
            _ => ticks.push((offset, offset + 1)),
        }
    }
    let mut next = std::collections::HashMap::new();
    let mut code_ends = std::collections::HashMap::new();
    for &(start, end) in ticks.iter().rev() {
        if let Some(close) = next.insert(end - start, end) {
            code_ends.insert(start, close);
        }
    }
    let mut link = format!("{lead}[");
    let mut chars = label.char_indices().peekable();
    while let Some((offset, ch)) = chars.next() {
        if let Some(&end) = (ch == '`').then(|| code_ends.get(&offset)).flatten() {
            // Escapes are literal inside code.
            link.push_str(&label[offset..end]);
            while chars.peek().is_some_and(|(offset, _)| *offset < end) {
                chars.next();
            }
            continue;
        }
        match ch {
            '\\' => {
                link.push(ch);
                if let Some((_, escaped)) = chars.peek().filter(|(_, ch)| ch.is_ascii_punctuation())
                {
                    // Preserve existing escapes without creating new code spans.
                    link.push(*escaped);
                    chars.next();
                } else {
                    link.push(ch);
                }
            }
            '[' | ']' | '<' | '>' | '`' => {
                link.push('\\');
                link.push(ch);
            }
            _ => link.push(ch),
        }
    }
    link.push_str("](");
    // Angle brackets allow unbalanced parentheses in a destination without
    // changing the URL spelling. Escape only actual Markdown metacharacters.
    let balanced = destination.chars().try_fold(0usize, |depth, ch| match ch {
        '(' => Some(depth + 1),
        ')' => depth.checked_sub(1),
        _ => Some(depth),
    }) == Some(0);
    if !balanced {
        link.push('<');
    }
    for (i, ch) in destination.char_indices() {
        let entity = ch == '&'
            && destination[i + 1..]
                .bytes()
                .take(33)
                .find(|b| !b.is_ascii_alphanumeric() && *b != b'#')
                == Some(b';');
        if matches!(ch, '\\' | '<' | '>') || entity {
            link.push('\\');
        }
        link.push(ch);
    }
    if !balanced {
        link.push('>');
    }
    link.push(')');
    link.push_str(trail);
    Some(link)
}

/// Returns trimmed text when it is exactly one HTTP(S) URL with a host.
fn web_url(text: &str) -> Option<&str> {
    let url = text.trim();
    if url.chars().any(|ch| ch.is_whitespace() || ch.is_control()) {
        return None;
    }
    let (scheme, _) = url.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    url::Url::parse(url).ok()?.host_str()?;
    Some(url)
}

/// Formats API tags for the single-line Properties field. Quote values that splitting,
/// trimming or deduplication would change. JSON strings also escape line breaks.
///
/// # Returns
/// Editable text that round-trips through `parse_tags_csv`.
///
/// # Panics
/// Serializing a Rust string to a JSON string cannot fail.
pub(super) fn format_tags_csv(tags: &[String]) -> String {
    let mut seen = std::collections::HashSet::new();
    tags.iter()
        .map(|tag| {
            if !seen.insert(tag.to_ascii_lowercase())
                || tag.is_empty()
                || tag.trim() != tag
                || tag.contains([',', '"'])
                || tag.chars().any(char::is_control)
            {
                serde_json::to_string(tag).expect("strings always serialize to JSON")
            } else {
                tag.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// Reads a quoted tag only if the entire field is one JSON string. Incomplete
/// quotes and text following a closing quote stay literal while editing.
///
/// # Returns
/// Decoded tag and the remaining fields, or None for ordinary text.
fn quoted_tag(input: &str) -> Option<(String, &str)> {
    if !input.starts_with('"') {
        return None;
    }
    let mut values = serde_json::Deserializer::from_str(input).into_iter::<String>();
    let tag = values.next()?.ok()?;
    let rest = input.get(values.byte_offset()..)?.trim_start();
    let rest = if rest.is_empty() {
        rest
    } else {
        rest.strip_prefix(',')?
    };
    Some((tag, rest))
}

/// Parses comma-separated tags. Unquoted fields keep the usual trimming
/// and ASCII case-insensitive deduplication. Quoted tags are exact values.
///
/// # Returns
/// Tags in input order.
pub(super) fn parse_tags_csv(mut input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut unquoted = std::collections::HashSet::new();
    while !input.is_empty() {
        input = input.trim_start();
        if let Some((tag, rest)) = quoted_tag(input) {
            // Exact fields should not suppress an ordinary tag after reordering.
            out.push(tag);
            input = rest;
            continue;
        }
        let (field, rest) = input.split_once(',').unwrap_or((input, ""));
        let tag = field.trim_end();
        if !tag.is_empty() && unquoted.insert(tag.to_ascii_lowercase()) {
            out.push(tag.to_string());
        }
        input = rest;
    }
    out
}

/// Builds a copyable API URL for the selected paste.
///
/// Unspecified bind addresses (0.0.0.0 / ::) are rewritten to loopback so the
/// copied link is locally routable in browsers and external apps.
///
/// # Arguments
/// - `addr`: Runtime API socket address.
/// - `id`: Paste id to include in the URL path.
///
/// # Returns
/// Routable API URL string for clipboard copy.
pub(super) fn api_paste_link_for_copy(addr: std::net::SocketAddr, id: &str) -> String {
    let routed = match addr.ip() {
        std::net::IpAddr::V4(ip) if ip.is_unspecified() => std::net::SocketAddr::new(
            std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            addr.port(),
        ),
        std::net::IpAddr::V6(ip) if ip.is_unspecified() => std::net::SocketAddr::new(
            std::net::IpAddr::V6(std::net::Ipv6Addr::LOCALHOST),
            addr.port(),
        ),
        _ => addr,
    };
    format!("http://{}/api/paste/{}", routed, id)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WordSelectionClass {
    Word,
    Punctuation,
}

fn classify_for_word_selection(text: &str, offset: usize, ch: char) -> Option<WordSelectionClass> {
    if ch.is_whitespace() {
        None
    } else if super::is_editor_word_char(ch)
        || (matches!(ch, '\'' | '’')
            && text[..offset]
                .chars()
                .next_back()
                .is_some_and(char::is_alphanumeric)
            && text[offset + ch.len_utf8()..]
                .chars()
                .next()
                .is_some_and(char::is_alphanumeric))
    {
        Some(WordSelectionClass::Word)
    } else {
        Some(WordSelectionClass::Punctuation)
    }
}

/// Returns a word-selection range (in char indices) around the given char index.
///
/// This is used for double-click selection in both the standard editor and the virtual editor.
/// Behavior is intentionally code-editor oriented:
/// - Word characters are `is_editor_word_char` (Unicode alnum + `_` + `$`)
/// - Punctuation/operators select as a contiguous run (e.g. `::`, `->`, `...`)
/// - Whitespace returns `None` (double-clicking whitespace does not select)
///
/// # Arguments
/// - `text`: Source text to scan.
/// - `char_index`: Cursor character index within `text`.
///
/// # Returns
/// `(start, end)` character range when a selection target exists.
///
/// # Panics
/// Panics only if internal UTF-8 boundary assumptions are violated.
pub(super) fn word_range_at(text: &str, char_index: usize) -> Option<(usize, usize)> {
    if text.is_empty() {
        return None;
    }

    let total_chars = text.chars().count();
    if total_chars == 0 {
        return None;
    }

    let target_char_index = char_index.min(total_chars.saturating_sub(1));
    let (byte_index, current) = text.char_indices().nth(target_char_index)?;
    let class = classify_for_word_selection(text, byte_index, current)?;

    // Expand left (without crossing whitespace boundaries).
    let mut start_byte = byte_index;
    for ch in text[..byte_index].chars().rev() {
        if classify_for_word_selection(text, start_byte - ch.len_utf8(), ch) == Some(class) {
            start_byte = start_byte.saturating_sub(ch.len_utf8());
        } else {
            break;
        }
    }

    // Expand right.
    let mut end_byte = byte_index + current.len_utf8();
    for ch in text[end_byte..].chars() {
        if classify_for_word_selection(text, end_byte, ch) == Some(class) {
            end_byte = end_byte.saturating_add(ch.len_utf8());
        } else {
            break;
        }
    }

    let start_char = text[..start_byte].chars().count();
    let selected_chars = text[start_byte..end_byte].chars().count();
    Some((start_char, start_char + selected_chars))
}

#[cfg(test)]
mod tests {
    use super::{
        api_paste_link_for_copy, count_label, display_language_label, format_fenced_code_block,
        format_markdown_link, format_tags_csv, parse_tags_csv, word_range_at,
    };

    #[test]
    fn markdown_link_skips_whitespace_only_selections() {
        for selection in ["\n", " \r\n\t", "\u{a0}"] {
            assert_eq!(
                format_markdown_link(selection, "https://example.test"),
                None,
                "{selection:?}"
            );
        }
    }

    #[test]
    fn format_fenced_code_block_uses_language_or_text_default() {
        assert_eq!(
            format_fenced_code_block("let x = 1;", Some("rust")),
            "```rust\nlet x = 1;\n```"
        );
        assert_eq!(
            format_fenced_code_block("print('hi')", None),
            "```text\nprint('hi')\n```"
        );
    }

    #[test]
    fn format_fenced_code_block_adds_no_blank_line_after_a_final_line_break() {
        assert_eq!(
            format_fenced_code_block("replicas: 3\n", Some("yaml")),
            "```yaml\nreplicas: 3\n```"
        );
        assert_eq!(
            format_fenced_code_block("dir\r\n", None),
            "```text\ndir\r\n```"
        );
        assert_eq!(
            format_fenced_code_block("trailing blank\n\n", None),
            "```text\ntrailing blank\n\n```",
            "a blank line that is part of the body stays"
        );
    }

    #[test]
    fn format_fenced_code_block_uses_a_delimiter_longer_than_content_runs() {
        assert_eq!(
            format_fenced_code_block("before\n```\nafter", Some("markdown")),
            "````markdown\nbefore\n```\nafter\n````"
        );
        assert_eq!(
            format_fenced_code_block("`````", None),
            "``````text\n`````\n``````"
        );
    }

    #[test]
    fn api_paste_link_for_copy_rewrites_unspecified_hosts() {
        let v4 = api_paste_link_for_copy(
            std::net::SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), 38411),
            "abc",
        );
        assert_eq!(v4, "http://127.0.0.1:38411/api/paste/abc");

        let v6 = api_paste_link_for_copy(
            std::net::SocketAddr::new(std::net::IpAddr::V6(std::net::Ipv6Addr::UNSPECIFIED), 38411),
            "abc",
        );
        assert_eq!(v6, "http://[::1]:38411/api/paste/abc");
    }

    #[test]
    fn count_label_matches_grammatical_number() {
        assert_eq!(count_label(0, "snapshot", "snapshots"), "0 snapshots");
        assert_eq!(count_label(1, "snapshot", "snapshots"), "1 snapshot");
        assert_eq!(count_label(2, "char", "chars"), "2 chars");
    }

    #[test]
    fn display_language_label_distinguishes_auto_and_manual_plain() {
        assert_eq!(display_language_label(None, false, false), "auto");
        assert_eq!(display_language_label(None, true, false), "plain");
        assert_eq!(display_language_label(Some("txt"), false, false), "plain");
        assert_eq!(display_language_label(Some("rust"), false, false), "rust");
        assert_eq!(display_language_label(Some("rust"), false, true), "plain");
    }

    #[test]
    fn parse_tags_csv_trims_and_dedupes_case_insensitively() {
        let parsed = parse_tags_csv(" rust,CLI, rust , cli ,");
        assert_eq!(parsed, vec!["rust".to_string(), "CLI".to_string()]);
    }

    #[test]
    fn tag_field_round_trips_api_values_on_one_line() {
        let tags = [
            "Rust",
            "rust",
            "rust",
            "",
            "  café  ",
            "東京, 日本",
            "a\nb",
            r#"quote"\"#,
        ]
        .map(str::to_owned);
        let text = format_tags_csv(&tags);
        assert!(!text.contains('\n'));
        assert_eq!(parse_tags_csv(&text), tags);
        assert_eq!(format_tags_csv(&["rust".into(), "CLI".into()]), "rust, CLI");
        assert_eq!(parse_tags_csv(r#""cli", CLI, Cli"#), ["cli", "CLI"]);
        assert_eq!(
            parse_tags_csv(r#"  "z, x" , rust, Rust, "Rust", "x"y, "z"#),
            ["z, x", "rust", "Rust", "\"x\"y", "\"z"]
        );
    }

    fn selected(text: &str, range: (usize, usize)) -> String {
        text.chars()
            .skip(range.0)
            .take(range.1.saturating_sub(range.0))
            .collect()
    }

    #[test]
    fn word_range_at_selects_identifier_tokens() {
        assert_eq!(word_range_at("'can't'", 2), Some((1, 6)));
        let text = "foo_bar$9 baz";
        let range = word_range_at(text, 4).expect("identifier range");
        assert_eq!(selected(text, range), "foo_bar$9");
    }

    #[test]
    fn word_range_at_selects_punctuation_runs() {
        let text = "foo::bar -> baz";
        let range = word_range_at(text, 4).expect("punctuation range");
        assert_eq!(selected(text, range), "::");
    }

    #[test]
    fn word_range_at_ignores_whitespace() {
        let text = "foo  bar";
        assert!(word_range_at(text, 3).is_none());
        assert!(word_range_at(text, 4).is_none());
    }

    #[test]
    fn word_range_at_supports_unicode_word_chars() {
        let text = "naive café 世界";
        let cafe_range = word_range_at(text, 8).expect("cafe range");
        assert_eq!(selected(text, cafe_range), "café");
        let world_range = word_range_at(text, 11).expect("world range");
        assert_eq!(selected(text, world_range), "世界");
    }
}
