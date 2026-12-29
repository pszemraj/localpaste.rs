//! Shell control structure (`for`, `while`, `until`, `if`, and `case` blocks)
//! inside command sequences.

use super::{has_prose_grammar, line_is_command, strip_shell_prompt};
use std::borrow::Cow;

/// Shell keywords that open, continue, or close a control block.
const CONTROL_KEYWORDS: &[&str] = &[
    "for", "while", "until", "if", "elif", "then", "else", "do", "done", "fi", "case", "esac",
];

/// A complete `for NAME in ...` loop can run unlisted tools. Use the same
/// statement boundaries as the block parser, which still validates the header,
/// `do` and every nested block before accepting the candidate.
///
/// # Returns
/// Whether the first and last statements could delimit a single loop.
pub(super) fn whole_for_candidate(lines: &[&str]) -> bool {
    lines.first().is_some_and(|line| {
        line.starts_with("for ")
            && statements(line)
                .first()
                .is_some_and(|header| header.contains(" in "))
    }) && lines
        .last()
        .is_some_and(|line| statements(line).last() == Some(&"done"))
}

/// Classify each line as shell control syntax or an ordinary line.
///
/// A control line starts with a keyword such as `for`, `if`, `do`, or `done`,
/// is a `case` item such as `start) systemctl start app ;;`, or ends a block
/// after a command (`ssh $host uptime; done`). Headers need their shape
/// (`for NAME in WORDS`, a condition without English grammar), blocks must
/// open and close in order with `do` and `then` where they belong, and a
/// command on a control line must itself be a command line. Prose such as
/// `if you see errors, call me` or `for the record` fails these checks.
///
/// # Arguments
/// - `lines`: Trimmed non-comment lines, optionally prompt-prefixed.
/// - `script`: Whether the lines form a script, so `echo` prints any words.
/// - `allow_unlisted`: Allow arbitrary command names in a whole `for` loop.
///
/// # Returns
/// For each line, whether it is control syntax, or `None` when a control line
/// is malformed or a block is left open.
pub(super) fn shell_control_lines(
    lines: &[&str],
    script: bool,
    allow_unlisted: bool,
) -> Option<Vec<bool>> {
    // Each open block: its closing keyword and the keyword its header awaits.
    let mut blocks: Vec<(&'static str, Option<&'static str>)> = Vec::new();
    let mut kinds = Vec::with_capacity(lines.len());
    for line in lines {
        let line = strip_shell_prompt(line.trim().trim_matches('`'));
        let statements = statements(line);
        let first = statements
            .first()
            .and_then(|s| s.split_whitespace().next())
            .unwrap_or_default();
        let case_item =
            blocks.last().is_some_and(|(closer, _)| *closer == "esac") && first.ends_with(')');
        let closes_block = statements.len() > 1
            && statements.last().is_some_and(|last| {
                ["done", "fi", "esac"].contains(&last.split_whitespace().next().unwrap_or_default())
            });
        if !CONTROL_KEYWORDS.contains(&first) && !case_item && !closes_block {
            // A command may not stand between a header and its `do` or `then`.
            if blocks.last().is_some_and(|(_, awaits)| awaits.is_some()) {
                return None;
            }
            kinds.push(false);
            continue;
        }
        for statement in statements {
            if !control_statement(statement, &mut blocks, script, allow_unlisted) {
                return None;
            }
        }
        kinds.push(true);
    }
    blocks.is_empty().then_some(kinds)
}

/// Join escaped newlines before checking block headers. A backslash in a
/// comment or single-quoted string leaves the next physical line independent.
///
/// # Returns
/// The logical shell input, borrowing the sample when it has no line continuations.
pub(super) fn join_continuations(sample: &str) -> Cow<'_, str> {
    if !sample.contains("\\\n") && !sample.contains("\\\r\n") {
        return Cow::Borrowed(sample);
    }
    let mut joined = String::with_capacity(sample.len());
    let mut state = LineState::default();
    for line in sample.split_inclusive('\n') {
        let body = line.trim_end_matches(['\r', '\n']);
        let continued = body
            .strip_suffix('\\')
            .filter(|_| line.ends_with('\n') && scan_line(body, &mut state, |_| {}));
        if let Some(prefix) = continued {
            joined.push_str(prefix);
        } else {
            joined.push_str(line);
            state = LineState::default();
        }
    }
    Cow::Owned(joined)
}

#[test]
fn only_unescaped_backslashes_outside_comments_and_single_quotes_join_lines() {
    assert_eq!(join_continuations("a\\\nb\\\r\nc\\"), "abc\\");
    assert_eq!(
        join_continuations("\"first\\\ndon't\\\nstop\""),
        "\"firstdon'tstop\""
    );
    assert_eq!(join_continuations("word\\\n#part\\\n2"), "word#part2");
    for literal in ["# trailing \\\nnext", "'quoted\\\n'", "pair\\\\\nnext"] {
        assert_eq!(join_continuations(literal), literal);
    }
}

/// Split a control line at each `;` outside quotes and parentheses, so an
/// arithmetic header `for ((i = 0; i < 3; i++))` and `echo "a; b"` stay whole.
/// Ignore comments before splitting so a commented-out closer cannot end a block.
fn statements(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    scan_line(line, &mut LineState::default(), |statement| {
        if !statement.is_empty() {
            out.push(statement);
        }
    });
    out
}

/// Lexical context carried across escaped newlines within a logical shell line.
#[derive(Default)]
struct LineState {
    depth: i32,
    quote: Option<char>,
    in_word: bool,
}

/// Emit trimmed statements and report whether an escape continues the line.
fn scan_line<'a>(line: &'a str, state: &mut LineState, mut emit: impl FnMut(&'a str)) -> bool {
    let mut start = 0;
    let mut chars = line.char_indices();
    while let Some((index, ch)) = chars.next() {
        if ch == '\\' && state.quote != Some('\'') {
            // An escaped character cannot end a quote, word or statement.
            if chars.next().is_none() {
                emit(line[start..].trim());
                return true;
            }
            state.in_word = true;
            continue;
        }
        match (state.quote, ch) {
            (Some(open), _) if ch == open => state.quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => state.quote = Some(ch),
            (None, '(') => state.depth += 1,
            (None, ')') => state.depth -= 1,
            (None, '#') if state.depth == 0 && !state.in_word => {
                emit(line[start..index].trim());
                return false;
            }
            (None, ';') if state.depth <= 0 => {
                emit(line[start..index].trim());
                start = index + 1;
            }
            _ => {}
        }
        state.in_word = !ch.is_whitespace() && ch != ';';
    }
    emit(line[start..].trim());
    false
}

/// Apply one `;`-separated statement of a control line to the open blocks.
fn control_statement(
    statement: &str,
    blocks: &mut Vec<(&'static str, Option<&'static str>)>,
    script: bool,
    allow_unlisted: bool,
) -> bool {
    let (keyword, rest) = statement
        .split_once(char::is_whitespace)
        .map_or((statement, ""), |(keyword, rest)| (keyword, rest.trim()));
    let condition = !rest.is_empty() && !has_prose_grammar(rest);
    let command =
        |text: &str| allow_unlisted || text.is_empty() || line_is_command(text, true, script);
    let top = blocks.last().copied();
    match keyword {
        "for" => {
            blocks.push(("done", Some("do")));
            for_header(rest)
        }
        "while" | "until" => {
            blocks.push(("done", Some("do")));
            condition
        }
        "if" => {
            blocks.push(("fi", Some("then")));
            condition
        }
        "case" => {
            blocks.push(("esac", None));
            rest.ends_with(" in") && rest.split_whitespace().count() == 2
        }
        "do" | "then" => match blocks.last_mut() {
            Some((_, awaits)) if *awaits == Some(keyword) => {
                *awaits = None;
                command(rest)
            }
            _ => false,
        },
        "elif" => match blocks.last_mut() {
            Some(("fi", awaits)) if awaits.is_none() => {
                *awaits = Some("then");
                condition
            }
            _ => false,
        },
        "else" => top == Some(("fi", None)) && command(rest),
        "done" | "fi" | "esac" => {
            // A loop may feed or redirect its output: `done < hosts.txt`.
            top == Some((keyword, None))
                && blocks.pop().is_some()
                && (rest.is_empty() || rest.starts_with(['<', '>', '|', '&']))
        }
        item if top == Some(("esac", None)) && item.ends_with(')') => command(rest),
        _ => top.is_none_or(|(_, awaits)| awaits.is_none()) && command(statement),
    }
}

/// Recognize `NAME in WORDS`, a bare `NAME`, or an arithmetic `((...))` loop header.
fn for_header(header: &str) -> bool {
    if header.starts_with("((") && header.ends_with("))") {
        return true;
    }
    let (name, words) = header
        .split_once(" in ")
        .map_or((header, None), |(name, words)| (name, Some(words.trim())));
    name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && words.is_none_or(|words| !words.is_empty() && !has_prose_grammar(words))
}
