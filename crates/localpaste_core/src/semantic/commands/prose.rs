//! Prose screening for command arguments and other ambiguous text.

/// Closed-class English words: articles, pronouns, prepositions, auxiliaries,
/// conjunctions, and question words. None of them is an operand of the listed
/// tools, so one unquoted occurrence marks a sentence that merely starts with a
/// tool name, such as `cargo build takes forever on my laptop`. The pronoun `I`
/// matches only in uppercase (`npm i` installs) and `am` is absent (`git am`).
const FUNCTION_WORDS: &[&str] = &[
    "a",
    "an",
    "the",
    "this",
    "that",
    "these",
    "those",
    "some",
    "any",
    "every",
    "my",
    "your",
    "our",
    "their",
    "his",
    "her",
    "its",
    "me",
    "you",
    "we",
    "us",
    "they",
    "them",
    "he",
    "him",
    "she",
    "it",
    "someone",
    "anyone",
    "everyone",
    "nothing",
    "something",
    "everything",
    "myself",
    "yourself",
    "itself",
    "about",
    "after",
    "at",
    "before",
    "behind",
    "between",
    "by",
    "during",
    "for",
    "from",
    "in",
    "into",
    "of",
    "on",
    "onto",
    "over",
    "per",
    "since",
    "through",
    "to",
    "under",
    "until",
    "upon",
    "with",
    "within",
    "without",
    "is",
    "are",
    "was",
    "were",
    "be",
    "been",
    "being",
    "has",
    "have",
    "had",
    "do",
    "does",
    "did",
    "can",
    "could",
    "will",
    "would",
    "shall",
    "should",
    "may",
    "might",
    "must",
    "not",
    "and",
    "or",
    "but",
    "because",
    "so",
    "if",
    "when",
    "while",
    "than",
    "then",
    "what",
    "why",
    "how",
    "who",
    "which",
    "where",
    "please",
];

/// Recognize English grammar among the unquoted words of a would-be command.
///
/// Prose evidence is closed-class: a function word, a contraction or other
/// mid-word apostrophe, a typographic quote, or sentence-ending punctuation
/// attached to a word (`ideas?`, `ERR!`, `tomorrow.`). Commas are not evidence
/// on their own because operand lists use them too. Quoted text and a trailing
/// `#` comment are skipped, so `echo 'this is a test'` stays a command.
///
/// # Arguments
/// - `text`: Command arguments, or a whole line, to inspect.
///
/// # Returns
/// Whether any unquoted word reads as part of a sentence.
pub(crate) fn has_prose_grammar(text: &str) -> bool {
    let mut chars = text.chars();
    let mut word = String::new();
    // Tracked per pushed character: quoted text does not end a word, so
    // rescanning the word at each quote would be quadratic in its length.
    let mut alphabetic_word = true;
    let mut quoted = false;
    loop {
        let ch = chars.next();
        match ch {
            None | Some(' ' | '\t' | '\r' | '\n') => {
                if !quoted && is_prose_word(&word) {
                    return true;
                }
                word.clear();
                alphabetic_word = true;
                quoted = false;
                if ch.is_none() {
                    return false;
                }
            }
            Some('#') if word.is_empty() && !quoted => return false,
            Some('’' | '‘' | '“' | '”') => return true,
            Some('\\') => {
                let _ = chars.next();
                word.push('_');
                alphabetic_word = false;
            }
            Some(quote @ ('\'' | '"')) => {
                // A shell never opens a quote mid-word in `it's` or `twitter's`;
                // only prose puts an apostrophe after letters.
                if quote == '\'' && !word.is_empty() && alphabetic_word {
                    return true;
                }
                quoted = true;
                loop {
                    match chars.next() {
                        // A quote continuing past this text is a multi-line string.
                        None => return false,
                        Some(close) if close == quote => break,
                        Some('\\') if quote == '"' => {
                            let _ = chars.next();
                        }
                        Some(_) => {}
                    }
                }
            }
            Some(other) => {
                word.push(other);
                alphabetic_word &= other.is_alphabetic();
            }
        }
    }
}

fn is_prose_word(word: &str) -> bool {
    let bare = word.trim_end_matches([',', ';', ':']);
    let stem = bare.trim_end_matches(['?', '!', '.']);
    // Sentences end in one dot or an ellipsis; two dots are a Git range
    // such as `main..`.
    let punctuated = stem.len() < bare.len() && &bare[stem.len()..] != "..";
    !stem.is_empty()
        && (stem == "I"
            || FUNCTION_WORDS.contains(&stem.to_lowercase().as_str())
            || (punctuated && stem.chars().all(char::is_alphabetic)))
}
