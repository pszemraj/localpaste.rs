//! Shared text and host normalization helpers.

use std::{borrow::Cow, net::IpAddr, ops::Range};
use unicode_normalization::char::{decompose_canonical, is_combining_mark};

/// Maximum byte sample used by local text classification/detection paths.
pub(crate) const TEXT_SAMPLE_MAX_BYTES: usize = 64 * 1024;

/// Trim an optional string and drop empty values.
///
/// # Returns
/// `None` when the input is missing or whitespace-only; otherwise the trimmed
/// string.
pub fn normalize_optional_nonempty(value: Option<String>) -> Option<String> {
    value.and_then(|raw| {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Return `true` when `host` is localhost or a loopback IP literal.
///
/// Supports bracketed IPv6 hosts (for example `[::1]`).
///
/// # Returns
/// `true` when `host` resolves to loopback identity (`localhost`, `127.0.0.0/8`,
/// or `::1`), otherwise `false`.
pub fn is_loopback_host(host: &str) -> bool {
    if host.eq_ignore_ascii_case("localhost") {
        return true;
    }
    let normalized_host = host
        .strip_prefix('[')
        .and_then(|value| value.strip_suffix(']'))
        .unwrap_or(host);
    normalized_host
        .parse::<IpAddr>()
        .map(|ip| ip.is_loopback())
        .unwrap_or(false)
}

/// Find the first ASCII case-insensitive match as a source-text byte range.
///
/// # Arguments
/// - `content`: Original text to search.
/// - `query_lower`: Nonempty, lowercase ASCII query.
///
/// # Returns
/// The first matching byte range, or `None` when no match exists.
///
/// # Panics
/// Panics when `query_lower` is empty; callers handle empty-query policy.
pub fn find_ascii_case_insensitive_range(content: &str, query_lower: &str) -> Option<Range<usize>> {
    let needle = query_lower.as_bytes();
    let bytes = content.as_bytes();
    let last_start = bytes.len().checked_sub(needle.len())?;
    // Skip directly to plausible starts without allocating a folded copy of the body.
    let first = needle[0];
    memchr::memchr2_iter(first, first.to_ascii_uppercase(), &bytes[..=last_start])
        .find(|&start| bytes[start..start + needle.len()].eq_ignore_ascii_case(needle))
        .map(|start| start..start + needle.len())
}

/// Treat punctuation beside a phrase as a boundary, keeping identifiers intact.
///
/// # Returns
/// Whether the character separates words in a title or wrapped phrase.
pub(crate) fn is_word_boundary(ch: char) -> bool {
    !ch.is_alphanumeric() && ch != '_' && !is_combining_mark(ch)
}

/// Find consecutive complete query words separated by any whitespace.
///
/// The fallback applies only to multiword queries after literal matching.
/// Insensitive callers supply a lowercased query. As with literal matching,
/// ASCII queries fold ASCII case only. Returns an original-text byte range.
fn find_whitespace_folded_range(
    content: &str,
    query: &str,
    case_sensitive: bool,
) -> Option<Range<usize>> {
    let mut query_words = query.split_whitespace();
    let first = query_words.next()?;
    let final_word = query_words.next_back()?;
    let words_match = |word: &str, expected: &str| {
        if case_sensitive {
            word == expected
        } else if query.is_ascii() {
            word.eq_ignore_ascii_case(expected)
        } else {
            word.to_lowercase() == expected
        }
    };
    let mut words = content.split_whitespace();
    while let Some(word) = words.next() {
        // Only the outer edges may have extra punctuation. Keep punctuation
        // supplied in the query, and keep byte ranges in the original text.
        let word = if first.starts_with(is_word_boundary) {
            word
        } else {
            word.trim_start_matches(is_word_boundary)
        };
        if !words_match(word, first) {
            continue;
        }
        let mut candidates = words.clone();
        if !query_words.clone().all(|expected| {
            candidates
                .next()
                .is_some_and(|candidate| words_match(candidate, expected))
        }) {
            continue;
        }
        let last = candidates.next()?;
        let last = if final_word.ends_with(is_word_boundary) {
            last
        } else {
            last.trim_end_matches(is_word_boundary)
        };
        if words_match(last, final_word) {
            let base = content.as_ptr() as usize;
            return Some(word.as_ptr() as usize - base..last.as_ptr() as usize - base + last.len());
        }
    }
    None
}

/// Find a body phrase after allowing whitespace and Latin accent variants.
///
/// Call after literal matching and pass an already lowercased insensitive
/// query. Accent matching is limited to canonically accented ASCII letters.
/// Other scripts and compatibility characters retain their original meaning.
///
/// # Arguments
/// - `content`: Original body to search.
/// - `query`: Phrase prepared for the requested case policy.
/// - `case_sensitive`: Retain exact case and accents when true.
///
/// # Returns
/// The first matching byte range in the original body, if any.
pub fn find_body_variant_range(
    content: &str,
    query: &str,
    case_sensitive: bool,
) -> Option<Range<usize>> {
    if let Some(range) = find_whitespace_folded_range(content, query, case_sensitive) {
        return Some(range);
    }
    let ascii_content = content.is_ascii();
    if case_sensitive || (query.is_ascii() && ascii_content) {
        return None;
    }
    let folded_query: String = latin_accent_fold(query).map(|(_, ch)| ch).collect();
    if folded_query.is_empty() || !folded_query.is_ascii() {
        return None;
    }
    let folded_content = if ascii_content {
        Cow::Borrowed(content)
    } else {
        Cow::Owned(latin_accent_fold(content).map(|(_, ch)| ch).collect())
    };
    let matched = find_ascii_case_insensitive_range(&folded_content, &folded_query)
        .or_else(|| find_whitespace_folded_range(&folded_content, &folded_query, false))?;
    if ascii_content {
        return Some(matched);
    }
    let mut folded_offset = 0;
    let mut start = None;
    for (source, ch) in latin_accent_fold(content) {
        let end = folded_offset + ch.len_utf8();
        if start.is_none() && matched.start < end {
            start = Some(source.start);
        }
        if matched.end <= end {
            return Some(start.unwrap_or(source.start)..source.end);
        }
        folded_offset = end;
    }
    None
}

/// Iterate scalars while collapsing an ASCII base and its combining accents
/// into one source range. Unrelated Unicode characters stay byte-for-byte.
fn latin_accent_fold(content: &str) -> impl Iterator<Item = (Range<usize>, char)> + '_ {
    let mut chars = content.char_indices().peekable();
    std::iter::from_fn(move || {
        let (start, ch) = chars.next()?;
        let mut end = start + ch.len_utf8();
        let folded = latin_base_letter(ch);
        if folded.is_some() {
            while let Some((index, mark)) = chars.next_if(|(_, mark)| is_combining_mark(*mark)) {
                end = index + mark.len_utf8();
            }
        }
        Some((start..end, folded.unwrap_or(ch)))
    })
}

/// Return a Latin base when the remaining canonical decomposition is accents.
fn latin_base_letter(ch: char) -> Option<char> {
    if ch.is_ascii() {
        return ch.is_ascii_alphabetic().then_some(ch);
    }
    let mut parts = 0;
    let mut base = None;
    decompose_canonical(ch, |part| {
        if parts == 0 && part.is_ascii_alphabetic() {
            base = Some(part);
        } else if !is_combining_mark(part) {
            base = None;
        }
        parts += 1;
    });
    (parts >= 2).then_some(base).flatten()
}

/// Return a byte-limited prefix without splitting a UTF-8 codepoint.
///
/// # Arguments
/// - `content`: Input text to truncate by byte count.
/// - `max_bytes`: Maximum number of bytes to include in the returned prefix.
///
/// # Returns
/// `content` when it already fits `max_bytes`; otherwise the largest prefix at or below `max_bytes` that ends on a character boundary.
///
/// # Panics
/// Panics only if the computed boundary is invalid; the loop keeps `end` on or below a valid UTF-8 character boundary.
pub(crate) fn utf8_prefix_by_bytes(content: &str, max_bytes: usize) -> &str {
    if content.len() <= max_bytes {
        return content;
    }
    let mut end = max_bytes;
    while end > 0 && !content.is_char_boundary(end) {
        end = end.saturating_sub(1);
    }
    &content[..end]
}

/// Sample complete LF/CRLF rows without splitting a final row at the byte cap.
///
/// # Arguments
/// - `content`: Text to sample.
/// - `max_bytes`: Byte cap for the UTF-8-safe prefix.
///
/// # Returns
/// Complete sampled rows, or the bounded prefix when no complete row fits.
///
/// # Panics
/// Slicing requires an in-bounds UTF-8 boundary; [`utf8_prefix_by_bytes`]
/// guarantees that invariant for the sampled prefix length.
pub(crate) fn complete_line_prefix_by_bytes(content: &str, max_bytes: usize) -> &str {
    let prefix = utf8_prefix_by_bytes(content, max_bytes);
    if prefix.len() == content.len()
        || prefix.ends_with('\n')
        || content[prefix.len()..].starts_with('\n')
        || content[prefix.len()..].starts_with("\r\n")
    {
        return prefix;
    }
    prefix.rfind('\n').map_or(prefix, |end| &prefix[..=end])
}

#[cfg(test)]
mod tests {
    use super::{
        complete_line_prefix_by_bytes, find_ascii_case_insensitive_range, is_loopback_host,
        normalize_optional_nonempty, utf8_prefix_by_bytes,
    };

    #[test]
    fn ascii_search_returns_the_first_source_byte_range() {
        for (body, query) in [
            ("", "a"),
            ("ab", "abc"),
            ("AaAab", "aab"),
            ("É猫Needle", "needle"),
            ("É猫NEEDLE and needle", "needle"),
            ("a...!?A", "!?a"),
            ("x-x", "-"),
            ("Kelvin", "k"),
        ] {
            let expected = body
                .to_ascii_lowercase()
                .find(query)
                .map(|i| i..i + query.len());
            assert_eq!(find_ascii_case_insensitive_range(body, query), expected);
        }
    }

    #[test]
    fn complete_line_samples_preserve_boundaries_and_single_line_prefixes() {
        assert_eq!(complete_line_prefix_by_bytes("one\ntwo\nthree", 6), "one\n");
        assert_eq!(
            complete_line_prefix_by_bytes("one\ntwo\nthree", 7),
            "one\ntwo"
        );
        assert_eq!(
            complete_line_prefix_by_bytes("one\r\ntwo\r\nthree", 8),
            "one\r\ntwo"
        );
        assert_eq!(
            complete_line_prefix_by_bytes("one\r\ntwo\r\nthree", 9),
            "one\r\ntwo\r"
        );
        assert_eq!(
            complete_line_prefix_by_bytes("ordinary single line prose", 15),
            "ordinary single"
        );
        assert_eq!(complete_line_prefix_by_bytes("ééé", 3), "é");
    }

    #[test]
    fn normalize_optional_nonempty_trims_and_drops_blank() {
        assert_eq!(
            normalize_optional_nonempty(Some("  value  ".to_string())),
            Some("value".to_string())
        );
        assert_eq!(normalize_optional_nonempty(Some("   ".to_string())), None);
        assert_eq!(normalize_optional_nonempty(None), None);
    }

    #[test]
    fn is_loopback_host_accepts_localhost_and_loopback_ips() {
        assert!(is_loopback_host("localhost"));
        assert!(is_loopback_host("127.0.0.1"));
        assert!(is_loopback_host("::1"));
        assert!(is_loopback_host("[::1]"));
        assert!(!is_loopback_host("example.com"));
        assert!(!is_loopback_host("192.168.1.20"));
    }

    #[test]
    fn utf8_prefix_by_bytes_preserves_character_boundaries() {
        let value = "abé日";

        assert_eq!(utf8_prefix_by_bytes(value, 0), "");
        assert_eq!(utf8_prefix_by_bytes(value, 1), "a");
        assert_eq!(utf8_prefix_by_bytes(value, 2), "ab");
        assert_eq!(utf8_prefix_by_bytes(value, 3), "ab");
        assert_eq!(utf8_prefix_by_bytes(value, 4), "abé");
        assert_eq!(utf8_prefix_by_bytes(value, 128), value);
        assert_eq!(utf8_prefix_by_bytes("", 4), "");
    }
}
