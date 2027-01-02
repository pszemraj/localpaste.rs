//! Command-line recognition shared by language detection and semantic kinds.
//!
//! A line is a command when it leads with a listed executable and none of its
//! unquoted words read as English grammar (see [`has_prose_grammar`]). Options,
//! paths, quotes, and operators establish command structure, but they never
//! outweigh prose evidence: sentences mention flags, paths, and numbers too.

use crate::text::{complete_line_prefix_by_bytes, TEXT_SAMPLE_MAX_BYTES};

/// Shell control blocks inside command sequences.
mod control;
use control::shell_control_lines;
mod prose;
pub(crate) use prose::has_prose_grammar;

/// Listed executable names shared by detection and semantic command handles.
pub(crate) const COMMANDS: &[&str] = &[
    "brew",
    "cargo",
    "git",
    "docker",
    "kubectl",
    "python",
    "python2",
    "python3",
    "nvidia-smi",
    "pytest",
    "uv",
    "pip",
    "npm",
    "pnpm",
    "yarn",
    "make",
    "just",
    "curl",
    "wget",
    "ssh",
    "torchrun",
    "srun",
    "accelerate",
    "vllm",
    "ls",
    "sudo",
    "echo",
    "printf",
    "systemctl",
    "conda",
    "mkdir",
    "rustup",
    "cp",
    "mv",
    "rm",
    "grep",
    "rg",
    "tar",
    "rsync",
    "scp",
    "chmod",
    "chown",
    "sed",
    "awk",
    "xargs",
    "ffmpeg",
    "jq",
    "gh",
    "helm",
    "terraform",
];

/// Shell builtins that prepare the session for the commands that follow.
const SETUP_COMMANDS: &[&str] = &["cd", "export", "source", "set"];

/// Git's own subcommands, which a bare `git` line must name to be a command.
pub(crate) const GIT_SUBCOMMANDS: &[&str] = &[
    "add",
    "am",
    "annotate",
    "apply",
    "archive",
    "bisect",
    "blame",
    "branch",
    "bundle",
    "cat-file",
    "check-attr",
    "check-ignore",
    "checkout",
    "cherry",
    "cherry-pick",
    "clean",
    "clone",
    "commit",
    "config",
    "count-objects",
    "credential",
    "describe",
    "diff",
    "difftool",
    "fetch",
    "filter-branch",
    "format-patch",
    "fsck",
    "gc",
    "grep",
    "hash-object",
    "help",
    "init",
    "lfs",
    "log",
    "ls-files",
    "ls-remote",
    "ls-tree",
    "maintenance",
    "merge",
    "merge-base",
    "mergetool",
    "mv",
    "notes",
    "prune",
    "pull",
    "push",
    "range-diff",
    "rebase",
    "reflog",
    "remote",
    "repack",
    "replace",
    "rerere",
    "reset",
    "restore",
    "rev-list",
    "rev-parse",
    "revert",
    "rm",
    "shortlog",
    "show",
    "show-ref",
    "sparse-checkout",
    "stash",
    "status",
    "submodule",
    "switch",
    "symbolic-ref",
    "tag",
    "update-index",
    "update-ref",
    "verify-commit",
    "verify-tag",
    "version",
    "whatchanged",
    "worktree",
];

/// Apply the prose check to a command's operands.
///
/// CMD's `set name=value` takes the rest of the line as the value, so an
/// assignment on a `set` line is structure regardless of the words around it.
/// An `echo` or `printf` message is printed text, so its words are not prose
/// evidence when it opens as a message of its own (see [`message_stands_alone`]).
fn operands_read_as_prose(command: &str, arguments: &[&str]) -> bool {
    let text = arguments.join(" ");
    let assignment = command == "set" && text.contains('=');
    let message = matches!(command, "echo" | "printf") && message_stands_alone(arguments);
    !(assignment || message) && has_prose_grammar(&text)
}

/// Recognize an `echo` or `printf` message that starts a sentence of its own.
///
/// A printed message opens with a capital letter (`echo Done deploying the
/// app`, `echo It's done`), a quote, or a `$` expansion. When the word after
/// `echo` continues in lowercase (`echo chamber is ...`, `echo what Sam
/// said`), or is the pronoun `I`, `echo` is part of an English sentence.
fn message_stands_alone(arguments: &[&str]) -> bool {
    arguments
        .iter()
        .find(|argument| !argument.starts_with('-'))
        .is_some_and(|first| {
            first.starts_with(['\'', '"', '$'])
                || (first.starts_with(char::is_uppercase)
                    && first.split(['\'', '’']).next() != Some("I"))
        })
}

/// Command-shape evidence for tools outside the executable handle list.
///
/// # Returns
/// Whether the line has prompt, assignment, flag, or path structure rather than prose.
pub(super) fn has_unlisted_command_syntax(line: &str) -> bool {
    let line = line.trim();
    let line = line.strip_prefix("> ").unwrap_or(line);
    let words: Vec<_> = line.split_whitespace().collect();
    if (matches!(words.first().copied(), Some("$" | "%"))
        && words.get(1).is_some_and(|word| {
            word.chars()
                .next()
                .is_some_and(|ch| ch.is_ascii_alphabetic() || ch == '_')
        }))
        || (words.first().is_some_and(|word| {
            word.contains('=')
                && word.split('=').next().is_some_and(|name| {
                    !name.is_empty()
                        && name
                            .chars()
                            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
                })
        }) && !super::formats::assignment(line)
            .is_some_and(|(_, value)| super::formats::assignment_value_reads_as_prose(value)))
    {
        return true;
    }
    let leading_executable = words.first().is_some_and(|word| {
        !word.is_empty()
            && word
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || matches!(ch, '_' | '-'))
    });
    leading_executable
        && !has_prose_grammar(&words.get(1..).unwrap_or_default().join(" "))
        && (words.iter().skip(1).any(|word| is_shell_option(word))
            || words.get(1).is_some_and(|word| is_shell_path(word)))
}

/// Extract a compact handle from a body led by a command.
///
/// The command must lead the paste (after optional `#` comments) and use an
/// executable's case-sensitive name. A body whose later lines include a prose
/// sentence is a note that quotes a command, so it gets no command handle,
/// unless a `$ ` or `% ` prompt marks the paste as a terminal transcript.
///
/// # Returns
/// A command and optional subcommand handle when the leading line has enough
/// command structure and no line reads as grammatical prose.
pub(super) fn extract_command_handle(sample: &str) -> Option<String> {
    // Keep the command-led and transcript heuristics when the sample ends
    // inside an argument, such as pasted terminal output with an apostrophe.
    let logical = control::shell_lines(sample)
        .unwrap_or_else(|| sample.lines().map(std::borrow::Cow::Borrowed).collect());
    let mut lines = logical
        .iter()
        .map(|line| line.trim())
        .filter(|line| !line.is_empty())
        .peekable();
    let leading_comment = lines.peek().is_some_and(|line| line.starts_with('#'));
    while lines.peek().is_some_and(|line| line.starts_with('#')) {
        let _ = lines.next();
    }
    let line = lines.next()?;
    let text = strip_shell_prompt(line.trim_matches('`'));
    let prefixed = assignment_prefixed_command(text);
    let is_prefixed = prefixed.is_some();
    let cmd = prefixed.or_else(|| ParsedCommand::split(text))?;
    let command = cmd.command;
    let is_regular_command = is_prefixed || COMMANDS.contains(&command);
    let is_setup_command = SETUP_COMMANDS.contains(&command);
    if !is_regular_command && !is_setup_command {
        return None;
    }

    let arguments = cmd.arguments.as_slice();
    let has_command_syntax = command_has_shell_syntax(cmd.text, arguments);
    let explicit_arguments = cmd.explicit_arguments();
    if line.starts_with("> ") && !explicit_arguments {
        return None;
    }
    let needs_context =
        leading_comment && !command_has_comment_evidence(command, explicit_arguments);
    let sequence = (needs_context || is_setup_command) && ShellCheck::Sequence.matches(sample);
    if needs_context && !sequence {
        return None;
    }

    let rest: Vec<&str> = lines.filter(|line| !line.starts_with('#')).collect();
    let script = cmd.anchors_script()
        || rest
            .iter()
            .filter_map(|line| ParsedCommand::parse(line))
            .any(|line| line.anchors_script());
    let valid = if is_setup_command {
        let next_command = sequence
            || rest
                .first()
                .and_then(|line| ParsedCommand::parse(line))
                .is_some_and(|cmd| cmd.valid(false, script));
        setup_command_is_valid(command, arguments, next_command)
            && (has_command_syntax || next_command)
    } else {
        regular_command_is_valid(command, arguments, has_command_syntax, script)
    };
    // A prompt marks a terminal transcript, whose later lines are output.
    // Otherwise a later prose sentence marks a note that quotes the command;
    // command lines and shell control lines are not prose, whatever their words.
    let transcript = line.starts_with("$ ") || line.starts_with("% ");
    let control = shell_control_lines(&rest, script, false);
    if !valid
        || (!transcript
            && rest.iter().enumerate().any(|(index, line)| {
                control.as_ref().and_then(|kinds| kinds.get(index)) != Some(&true)
                    && !ParsedCommand::parse(line).is_some_and(|cmd| cmd.valid(true, script))
                    && has_prose_grammar(line)
                    && super::looks_like_prose(line)
            }))
    {
        return None;
    }

    let sub = arguments
        .first()
        .copied()
        .map(super::clean_atom)
        .filter(|value| !value.is_empty() && !value.starts_with('-'));
    Some(match sub {
        Some(sub) => format!("{command} {sub}"),
        None => command.to_string(),
    })
}

/// Words borrowed from one logical line after removing a shell prompt.
pub(super) struct ParsedCommand<'a> {
    text: &'a str,
    pub(super) command: &'a str,
    pub(super) arguments: Vec<&'a str>,
}

impl<'a> ParsedCommand<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        Self::split(strip_shell_prompt(line.trim().trim_matches('`')))
    }

    /// # Returns
    /// The executable and operands from unmodified text, or `None` for a blank line.
    pub(super) fn split(text: &'a str) -> Option<Self> {
        let mut words = text.split_whitespace();
        Some(Self {
            text,
            command: words.next()?,
            arguments: words.collect(),
        })
    }

    fn valid(&self, next_command: bool, script: bool) -> bool {
        if COMMANDS.contains(&self.command) {
            regular_command_is_valid(
                self.command,
                &self.arguments,
                command_has_shell_syntax(self.text, &self.arguments),
                script,
            )
        } else {
            SETUP_COMMANDS.contains(&self.command)
                && setup_command_is_valid(self.command, &self.arguments, next_command)
        }
    }

    // Setup builtins alone do not establish that prose after echo is script output.
    fn anchors_script(&self) -> bool {
        COMMANDS.contains(&self.command)
            && !matches!(self.command, "echo" | "printf")
            && self.valid(false, false)
    }
}

/// Reject prose uses of a listed executable and Git lines without a subcommand.
///
/// In a script, `echo` and `printf` print whatever words they are given, as
/// Makefile recipes do, so their operands face no prose check.
fn regular_command_is_valid(
    command: &str,
    arguments: &[&str],
    has_shell_syntax: bool,
    script: bool,
) -> bool {
    ((script && matches!(command, "echo" | "printf"))
        || !operands_read_as_prose(command, arguments))
        && (command != "git"
            || has_shell_syntax
            || arguments
                .first()
                .is_some_and(|subcommand| GIT_SUBCOMMANDS.contains(subcommand)))
}

/// Recognize argument structure specific to shell setup commands.
///
/// # Arguments
/// - `command`: Leading executable or shell builtin word.
/// - `arguments`: Whitespace-separated arguments following that word.
/// - `next_command`: Whether the immediately following substantive line is a command.
///
/// # Returns
/// Whether arguments form an assignment, shell option, or setup path rather
/// than prose that merely contains punctuation or numbers.
pub(super) fn setup_command_is_valid(
    command: &str,
    arguments: &[&str],
    next_command: bool,
) -> bool {
    if operands_read_as_prose(command, arguments) {
        return false;
    }
    let quoted_argument = arguments.first().is_some_and(|first| {
        ['\'', '"'].iter().any(|quote| {
            first.starts_with(*quote) && arguments.iter().any(|part| part.ends_with(*quote))
        })
    });
    let compact_arguments = |arguments: &[&str]| {
        !arguments.is_empty()
            && arguments.iter().all(|part| {
                part.chars()
                    .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
            })
    };
    let control_operator = arguments
        .iter()
        .enumerate()
        .find(|(_, part)| part.contains(['&', '|', ';']))
        .is_some_and(|(index, part)| {
            let mut prefix: Vec<&str> = arguments.iter().take(index).copied().collect();
            let head = part.split(['&', '|', ';']).next().unwrap_or_default();
            if !head.is_empty() {
                prefix.push(head);
            }
            compact_arguments(&prefix)
        });
    let structured = match command {
        "export" => {
            arguments
                .first()
                .is_some_and(|argument| argument.starts_with('-'))
                || arguments.iter().any(|argument| argument.contains('='))
        }
        "set" => {
            arguments.len() == 1
                || arguments
                    .first()
                    .is_some_and(|argument| argument.starts_with(['-', '+', '/']))
                || arguments.iter().any(|argument| argument.contains('='))
        }
        "cd" => {
            arguments.len() == 1
                || arguments
                    .first()
                    .is_some_and(|path| path.starts_with('-') || path.contains(['/', '\\']))
        }
        "source" => arguments
            .first()
            .is_some_and(|path| path.contains(['.', '/', '\\']) || path.starts_with('~')),
        _ => false,
    };
    structured
        || quoted_argument
        || control_operator
        || (next_command && compact_arguments(arguments))
}

/// Remove an optional leading shell prompt from a command line.
///
/// # Arguments
/// - `line`: Command line after whitespace and backtick trimming.
///
/// # Returns
/// The command after a shell prompt, or an empty string for a prompt alone.
pub(super) fn strip_shell_prompt(line: &str) -> &str {
    match line.strip_prefix(['$', '%', '>']) {
        Some("") => "",
        Some(rest) => rest.strip_prefix(' ').unwrap_or(line),
        None => line,
    }
}

/// Recognize quoting, operators, paths, or options establishing shell structure.
///
/// # Arguments
/// - `line`: Command line without a leading shell prompt.
/// - `arguments`: Whitespace-separated arguments following the command word.
///
/// # Returns
/// Whether shell syntax supplies command evidence beyond the leading word.
fn command_has_shell_syntax(line: &str, arguments: &[&str]) -> bool {
    line.contains(['\'', '"', '$', '|', '>', '<', '=', '/', '\\', ';', '&'])
        || arguments.iter().any(|part| part.starts_with('-'))
}

/// Recognize an option token rather than a separated prose dash.
///
/// # Returns
/// Whether a dash-prefixed token contains an option name or number.
fn is_shell_option(value: &str) -> bool {
    value
        .strip_prefix('-')
        .map(|rest| rest.trim_start_matches('-'))
        .and_then(|rest| rest.chars().next())
        .is_some_and(|ch| ch.is_ascii_alphanumeric())
}

/// Recognize a compact path operand, excluding URLs.
///
/// # Returns
/// Whether the argument names a path rather than a prose URL.
pub(super) fn is_shell_path(value: &str) -> bool {
    !value.contains("://")
        && (value.contains(['/', '\\'])
            || matches!(value, "." | "..")
            || value
                .strip_prefix('.')
                .and_then(|rest| rest.chars().next())
                .is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_'))
}

impl ParsedCommand<'_> {
    /// # Returns
    /// Whether the operands establish a command through syntax or tool-specific usage.
    pub(super) fn explicit_arguments(&self) -> bool {
        let command = self.command;
        let line = self.text;
        let arguments = self.arguments.as_slice();
        let Some(first) = arguments.first() else {
            return false;
        };
        if arguments.iter().any(|argument| is_shell_option(argument))
            || is_shell_path(first)
            || first.contains('$')
            || line.contains(['|', '>', '<', '=', ';', '&'])
            || ['\'', '"'].iter().any(|quote| {
                first.starts_with(*quote) && arguments.iter().any(|part| part.ends_with(*quote))
            })
        {
            return true;
        }
        match command {
            "git" => GIT_SUBCOMMANDS.contains(first),
            "echo" | "printf" => true,
            "python" | "pytest" | "torchrun" => first.ends_with(".py"),
            "srun" => true,
            "accelerate" => *first == "launch",
            "vllm" => *first == "serve",
            "curl" => first.starts_with("https://") || first.starts_with("http://"),
            "ssh" => first
                .split_once('@')
                .is_some_and(|(user, host)| !user.is_empty() && !host.is_empty()),
            "docker" if *first == "ps" => true,
            "npm" if *first == "i" => true,
            "brew" | "cargo" | "conda" | "docker" | "kubectl" | "npm" | "pip" | "pnpm"
            | "rustup" | "systemctl" | "uv" | "yarn" => [
                "activate",
                "add",
                "build",
                "check",
                "ci",
                "clippy",
                "exec",
                "fmt",
                "get",
                "install",
                "list",
                "remove",
                "restart",
                "run",
                "show",
                "start",
                "status",
                "stop",
                "test",
                "toolchain",
                "uninstall",
                "update",
            ]
            .contains(first),
            _ => false,
        }
    }
}

/// Accept listed executables after comments without enumerating every tool action.
///
/// The prose check has already run, so any listed command except a bare `ls`
/// (a common to-do word) is technical once a comment introduces it. Quoted lines
/// continue to require [`ParsedCommand::explicit_arguments`] so ordinary
/// blockquotes do not become shell snippets.
fn command_has_comment_evidence(command: &str, explicit_arguments: bool) -> bool {
    explicit_arguments || command != "ls"
}

/// Find the invocation in a line that sets environment variables before running a command.
///
/// # Returns
/// A command with explicit operands after one or more environment assignments.
pub(super) fn assignment_prefixed_command(line: &str) -> Option<ParsedCommand<'_>> {
    let mut command_line = line;
    while let Some((name, value)) = command_line.split_once('=') {
        if !super::formats::is_assignment_key(name) {
            break;
        }
        command_line = shell_assignment_value_tail(value, false)?.trim_start();
    }
    if command_line.len() == line.len() || command_line.contains(['\n', '\r']) {
        return None;
    }
    let cmd = ParsedCommand::split(command_line)?;
    (cmd.command
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.' | b'/'))
        && (cmd.explicit_arguments()
            || (COMMANDS.contains(&cmd.command) && !cmd.arguments.is_empty()))
        && regular_command_is_valid(cmd.command, &cmd.arguments, false, false))
    .then_some(cmd)
}

/// Skip the assignment value to the following shell word, honoring quotes and escapes.
///
/// # Arguments
/// - `value`: Shell input after the assignment's equals sign.
/// - `assignments_only`: Reject unquoted operators when collecting variable names.
///
/// # Returns
/// The next word or an empty suffix for a complete final value. Reject
/// incomplete quotes and, for assignment-only blocks, shell operators.
pub(super) fn shell_assignment_value_tail(value: &str, assignments_only: bool) -> Option<&str> {
    let mut quote = None;
    let mut chars = value.char_indices();
    while let Some((offset, ch)) = chars.next() {
        match (quote, ch) {
            (None | Some('"'), '\\') => {
                chars.next()?;
            }
            (Some(active), current) if active == current => quote = None,
            (None, '"' | '\'') => quote = Some(ch),
            (None, ' ' | '\t') => return value.get(offset..),
            (None, ';' | '&' | '|' | '<' | '>') if assignments_only => return None,
            _ => {}
        }
    }
    quote.is_none().then_some("")
}

/// Which shell evidence the caller can use to identify a paste.
pub(crate) enum ShellCheck {
    /// A script or a command with a leading comment or prompt.
    Sequence,
    /// One explicit tool invocation, excluding ambiguous Batch builtins.
    #[cfg(any(feature = "magika", test))]
    Standalone,
    /// Language detection accepts either form.
    Either,
}

impl ShellCheck {
    /// # Returns
    /// Whether the bounded script sample or the entire standalone invocation satisfies the selected check.
    pub(crate) fn matches(self, content: &str) -> bool {
        if matches!(self, Self::Sequence | Self::Either) {
            let sample = complete_line_prefix_by_bytes(content.trim_start(), TEXT_SAMPLE_MAX_BYTES);
            let contextual = sample.starts_with(['#', '$', '%', '>']);
            let sequence = control::shell_lines(sample)
                .is_some_and(|lines| valid_sequence(&lines, contextual));
            if sequence || matches!(self, Self::Sequence) {
                return sequence;
            }
        }

        // A single physical line can be incomplete interactive input.
        let text = content.trim();
        let logical;
        let line = if text.contains(['\n', '\r']) {
            let Some(lines) = control::shell_lines(text) else {
                return false;
            };
            logical = lines;
            let [line] = logical.as_slice() else {
                return false;
            };
            line.as_ref()
        } else {
            text
        };
        let invocation = strip_shell_prompt(line.trim_matches('`'));
        assignment_prefixed_command(invocation).is_some()
            || ParsedCommand::split(invocation).is_some_and(|cmd| {
                !matches!(cmd.command, "echo" | "mkdir")
                    && COMMANDS.contains(&cmd.command)
                    && cmd.explicit_arguments()
                    && regular_command_is_valid(cmd.command, &cmd.arguments, true, false)
            })
    }
}

/// Accept a complete loop, two or more commands or one contextual command.
/// Control blocks must open and close in order (see [`shell_control_lines`]).
fn valid_sequence(logical: &[std::borrow::Cow<'_, str>], contextual: bool) -> bool {
    let lines: Vec<&str> = logical
        .iter()
        .map(|line| line.as_ref())
        .filter(|line| !line.starts_with('#'))
        .collect();
    if lines.is_empty() {
        return false;
    }
    let parsed: Vec<_> = lines
        .iter()
        .map(|line| ParsedCommand::parse(line))
        .collect();
    let script = parsed.iter().flatten().any(ParsedCommand::anchors_script);
    let whole_loop = control::whole_loop_candidate(&lines);
    let Some(control) = shell_control_lines(&lines, script, whole_loop) else {
        return false;
    };
    if whole_loop {
        return true;
    }
    let single = lines.len() == 1;
    if single && !contextual {
        return false;
    }
    for (index, (cmd, is_control)) in parsed.into_iter().zip(control).enumerate() {
        if is_control {
            if single {
                return false;
            }
            continue;
        }
        let Some(mut cmd) = cmd else { return false };
        let line = lines[index].trim_matches('`');
        let quoted = line.starts_with("> ");
        if single || quoted {
            let explicit = cmd.explicit_arguments();
            if quoted && !explicit {
                return false;
            }
            if single
                && !line.starts_with("$ ")
                && !line.starts_with("% ")
                && !command_has_comment_evidence(cmd.command, explicit)
            {
                return false;
            }
        }
        // A blockquote can contain a prompt, and a prompt can introduce inline code.
        // The outer line supplies the evidence above. Validate the invocation inside it.
        let inner = strip_shell_prompt(cmd.text.trim().trim_matches('`'));
        if inner.len() != cmd.text.len() {
            let Some(invocation) = ParsedCommand::split(inner) else {
                return false;
            };
            cmd = invocation;
        }
        if !cmd.valid(index + 1 < lines.len(), script) {
            return false;
        }
    }
    true
}
