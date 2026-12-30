//! Shell control structure (`for`, `while`, `until`, `if`, and `case` blocks)
//! inside command sequences.

use super::{has_prose_grammar, line_is_command, strip_shell_prompt};
use std::borrow::Cow;
use std::collections::VecDeque;

/// Shell keywords that open, continue, or close a control block.
const CONTROL_KEYWORDS: &[&str] = &[
    "for", "while", "until", "if", "elif", "then", "else", "do", "done", "fi", "case", "esac",
];

/// A complete loop with a recognizable header can run unlisted tools. Use the same
/// statement boundaries as the block parser, which still validates the header,
/// `do` and every nested block before accepting the candidate.
///
/// # Returns
/// Whether the first and last statements could delimit a single loop.
pub(super) fn whole_loop_candidate(lines: &[&str]) -> bool {
    lines.first().is_some_and(|line| {
        let (keyword, header) = split_word(line);
        statements(header)
            .first()
            .is_some_and(|header| match keyword {
                "for" => for_header_parts(header).1.is_some() || header.starts_with("(("),
                "while" | "until" => {
                    let (head, _) = split_word(header);
                    matches!(head, "true" | "false" | "read" | "test" | "[" | "[[")
                        || header.starts_with("((")
                }
                _ => false,
            })
    }) && lines
        .last()
        .and_then(|line| statements(line).last().copied())
        .is_some_and(|closing| split_word(closing).0 == "done")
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
            blocks.last().is_some_and(|(closer, _)| *closer == "esac") && is_case_pattern(first);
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

/// Collect command lines before checking control structure. Newlines inside
/// quotes stay within the command and backslash-newline joins adjacent text.
/// Here-document bodies are data, even when they contain shell keywords.
///
/// # Arguments
/// - `sample`: Bounded shell snippet with its original indentation.
///
/// # Returns
/// The logical shell lines, or `None` for an incomplete quote, continuation,
/// or here-document. Ordinary lines borrow the original sample.
pub(super) fn shell_lines(sample: &str) -> Option<Vec<Cow<'_, str>>> {
    let mut lines = Vec::new();
    let mut joined: Option<String> = None;
    let mut heredocs: VecDeque<HereDoc> = VecDeque::new();
    let mut state = LineState::default();
    for line in sample.split_inclusive('\n') {
        let (body, newline) = line.strip_suffix('\n').map_or((line, false), |body| {
            (body.strip_suffix('\r').unwrap_or(body), true)
        });
        if let Some(heredoc) = heredocs.front_mut() {
            if heredoc.consume_line(body, newline) {
                heredocs.pop_front();
            }
            continue;
        }

        let escaped = scan_line(body, &mut state, |_| {}, |_| {});
        let continuation = body.strip_suffix('\\').filter(|_| escaped && newline);
        if continuation.is_some() || state.quote.is_some() {
            let joined = joined.get_or_insert_with(String::new);
            joined.push_str(continuation.unwrap_or(body));
            if continuation.is_none() {
                joined.push('\n');
            }
            continue;
        }

        let logical = match joined.take() {
            None => Cow::Borrowed(body.trim()),
            Some(mut joined) => {
                joined.push_str(body);
                Cow::Owned(joined.trim().to_owned())
            }
        };
        state = LineState::default();
        if logical.is_empty() {
            continue;
        }
        if logical.contains("<<") {
            let command = strip_shell_prompt(logical.trim_matches('`'));
            let mut valid = true;
            scan_line(
                command,
                &mut state,
                |_| {},
                |tail| {
                    if let Some(heredoc) = HereDoc::from_redirect(tail) {
                        heredocs.push_back(heredoc);
                    } else {
                        valid = false;
                    }
                },
            );
            if !valid {
                return None;
            }
            state = LineState::default();
        }
        lines.push(logical);
    }
    (joined.is_none() && heredocs.is_empty()).then_some(lines)
}

#[test]
fn only_unescaped_backslashes_outside_comments_and_single_quotes_join_lines() {
    assert_eq!(shell_lines("a\\\nb\\\r\nc\\").unwrap(), ["abc\\"]);
    assert_eq!(
        shell_lines("\"first\\\ndon't\\\nstop\"").unwrap(),
        ["\"firstdon'tstop\""]
    );
    assert_eq!(shell_lines("word\\\n#part\\\n2").unwrap(), ["word#part2"]);
    assert_eq!(
        shell_lines("# trailing \\\nnext").unwrap(),
        ["# trailing \\", "next"]
    );
    assert_eq!(shell_lines("'quoted\\\n'").unwrap(), ["'quoted\\\n'"]);
    assert_eq!(shell_lines("pair\\\\\nnext").unwrap(), ["pair\\\\", "next"]);
}

/// A pending here-document terminator, with optional tab stripping for `<<-`.
struct HereDoc {
    delimiter: String,
    strip_tabs: bool,
    quoted: bool,
    joined: String,
}

impl HereDoc {
    /// Read a delimiter word after `<<` and apply shell quote removal.
    fn from_redirect(tail: &str) -> Option<Self> {
        let (word, strip_tabs) = tail
            .strip_prefix('-')
            .map_or((tail, false), |tail| (tail, true));
        let word = word.trim_start_matches([' ', '\t']);
        if word.is_empty() || word.starts_with('#') {
            return None;
        }

        let mut delimiter = String::new();
        let mut chars = word.chars().peekable();
        let mut quote = None;
        let mut quoted = false;
        let mut consumed = false;
        while let Some(ch) = chars.next() {
            match (quote, ch) {
                (None, ' ' | '\t' | '\n' | ';' | '|' | '&' | '(' | ')' | '<' | '>') => break,
                (None, '\'' | '"') => {
                    quote = Some(ch);
                    quoted = true;
                }
                (Some(open), _) if ch == open => quote = None,
                (None, '\\') => {
                    delimiter.push(chars.next()?);
                    quoted = true;
                }
                (Some('"'), '\\')
                    if chars
                        .peek()
                        .is_some_and(|ch| matches!(ch, '$' | '`' | '"' | '\\')) =>
                {
                    delimiter.push(chars.next()?);
                }
                _ => delimiter.push(ch),
            }
            consumed = true;
        }
        (consumed && quote.is_none()).then_some(Self {
            delimiter,
            strip_tabs,
            quoted,
            joined: String::new(),
        })
    }

    /// Read one body line, applying unquoted backslash-newline escapes before
    /// checking the delimiter.
    fn consume_line(&mut self, line: &str, newline: bool) -> bool {
        if !self.quoted && newline {
            let backslashes = line.bytes().rev().take_while(|&byte| byte == b'\\').count();
            if let Some(prefix) = line.strip_suffix('\\').filter(|_| backslashes % 2 == 1) {
                self.joined.push_str(prefix);
                return false;
            }
        }
        if self.joined.is_empty() {
            return self.ends_at(line);
        }
        self.joined.push_str(line);
        let ends = self.ends_at(&self.joined);
        self.joined.clear();
        ends
    }

    /// Match the terminator without trimming spaces or trailing tabs.
    fn ends_at(&self, line: &str) -> bool {
        let line = if self.strip_tabs {
            line.trim_start_matches('\t')
        } else {
            line
        };
        line == self.delimiter
    }
}

/// Split a control line at each `;` outside quotes and parentheses, so an
/// arithmetic header `for ((i = 0; i < 3; i++))` and `echo "a; b"` stay whole.
/// Ignore comments before splitting so a commented-out closer cannot end a block.
fn statements(line: &str) -> Vec<&str> {
    let mut out = Vec::new();
    scan_line(
        line,
        &mut LineState::default(),
        |statement| {
            if !statement.is_empty() {
                out.push(statement);
            }
        },
        |_| {},
    );
    out
}

/// Lexical context carried through a logical shell line.
#[derive(Default)]
struct LineState {
    depth: usize,
    quote: Option<char>,
    in_word: bool,
}

/// Emit trimmed statements and here-document operands outside quotes and
/// parentheses. Return whether a trailing escape continues the line.
fn scan_line<'a>(
    line: &'a str,
    state: &mut LineState,
    mut emit: impl FnMut(&'a str),
    mut heredoc: impl FnMut(&'a str),
) -> bool {
    let mut start = 0;
    let mut chars = line.char_indices().peekable();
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
            // A case pattern can end in `)` without an opening `(`.
            (None, ')') => state.depth = state.depth.saturating_sub(1),
            (None, '<') if chars.peek().is_some_and(|(_, ch)| *ch == '<') => {
                chars.next();
                if chars.peek().is_some_and(|(_, ch)| *ch == '<') {
                    chars.next(); // A here-string has no termination line.
                } else if state.depth == 0 {
                    heredoc(&line[index + 2..]);
                }
            }
            (None, '#') if state.depth == 0 && !state.in_word => {
                emit(line[start..index].trim());
                return false;
            }
            (None, ';') if state.depth == 0 => {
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

/// Split the leading whitespace-delimited word from the rest of a trimmed statement.
fn split_word(statement: &str) -> (&str, &str) {
    statement
        .split_once(char::is_whitespace)
        .map_or((statement, ""), |(word, rest)| (word, rest.trim_start()))
}

/// Recognize a case pattern followed by its closing parenthesis.
fn is_case_pattern(word: &str) -> bool {
    word.strip_suffix(')')
        .is_some_and(|pattern| !matches!(pattern, "" | "("))
}

/// Apply one `;`-separated statement of a control line to the open blocks.
fn control_statement(
    statement: &str,
    blocks: &mut Vec<(&'static str, Option<&'static str>)>,
    script: bool,
    allow_unlisted: bool,
) -> bool {
    let (keyword, rest) = split_word(statement);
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
            let (subject, rest) = split_word(rest);
            let (in_word, first_arm) = split_word(rest);
            let (pattern, body) = split_word(first_arm);
            blocks.push(("esac", None));
            !subject.is_empty()
                && in_word == "in"
                && (first_arm.is_empty() || (is_case_pattern(pattern) && command(body)))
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
        item if top == Some(("esac", None)) && is_case_pattern(item) => command(rest),
        _ => top.is_none_or(|(_, awaits)| awaits.is_none()) && command(statement),
    }
}

/// Separate a loop variable from explicit `in` operands using shell word spacing.
fn for_header_parts(header: &str) -> (&str, Option<&str>) {
    let (name, rest) = split_word(header);
    let (keyword, words) = split_word(rest);
    if keyword == "in" {
        (name, Some(words))
    } else {
        (header, None)
    }
}

/// Recognize `NAME in WORDS`, a bare `NAME`, or an arithmetic `((...))` loop header.
fn for_header(header: &str) -> bool {
    if header.starts_with("((") && header.ends_with("))") {
        return true;
    }
    let (name, words) = for_header_parts(header);
    name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        // Loop values are operands, even when they are also ordinary words.
        // The enclosing parser still requires a matching `do` and `done`.
        && words.is_none_or(|words| !words.is_empty())
}
/// Read shell assignments preceding a command, honoring quoted and escaped spaces.
///
/// # Returns
/// The name, assigned value, and remaining command text for each prefix assignment.
pub(in crate::semantic) fn shell_assignments(
    mut rest: &str,
) -> impl Iterator<Item = (&str, &str, &str)> {
    std::iter::from_fn(move || {
        let (key, value) = rest.split_once('=')?;
        if !crate::semantic::formats::is_assignment_key(key) {
            return None;
        }
        let tail = shell_assignment_value_tail(value).unwrap_or_default();
        rest = tail.trim_start();
        Some((key, value.strip_suffix(tail)?, rest))
    })
}

/// Skip an assignment's value to the next shell word, honoring quotes and escapes.
fn shell_assignment_value_tail(value: &str) -> Option<&str> {
    let mut quote = None;
    let mut chars = value.char_indices();
    while let Some((offset, ch)) = chars.next() {
        match (quote, ch) {
            (None | Some('"'), '\\') => {
                chars.next();
            }
            (Some(active), current) if active == current => quote = None,
            (None, '"' | '\'') => quote = Some(ch),
            (None, ' ' | '\t') => return value.get(offset..),
            _ => {}
        }
    }
    None
}
