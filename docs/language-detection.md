# Language Detection and Highlighting

Language detection supplies a stored label for highlighting and export. Search and smart collections use [separate metadata derived from the paste](#filter-and-search-semantics).

## Feature topology

- `localpaste_core` keeps `magika` as opt-in (`default = []`).
- `localpaste_gui` and `localpaste_server` enable `magika` by default.
- `localpaste_cli` sends content to the HTTP API, which runs the same detector in the GUI and headless server.

Magika builds download ONNX Runtime binaries. [`MAGIKA_FORCE_CPU`](config_reference.env) controls provider selection. To run detection without Magika, disable the binary crate's default features.

```bash
cargo run -p localpaste_gui --bin localpaste-gui --no-default-features
# Or run the headless server with the same fallback:
cargo run -p localpaste_server --bin localpaste --no-default-features
```

## Detection flow

[Auto detection](../crates/localpaste_core/src/detection/mod.rs) requires at least 64 trimmed Unicode characters and three non-blank lines. Content below either minimum stays unresolved. Selecting Auto clears the label and defers detection to the next content edit. A concrete result locks the language until the paste returns to Auto. An unresolved paste displays `auto`. Choose **Plain text** to lock it to plain rendering.

For API creates, a supplied `language` takes precedence and locks by default. Without a language, omitting `language_is_manual` runs detection immediately, and setting it to `false` defers detection to a content update. An update can return a locked paste to Auto with `language_is_manual: false` and no `language`. When that request also supplies content, detection runs on the new body.

1. Structural overrides look for a standalone Markdown fence, a source shebang, Python compound statements, a leading Rust item, colon-headed notes, Makefiles, shell command sequences, and [runtime output](#filter-and-search-semantics).
2. With the `magika` feature, the model classifies the body with CRLF normalized to LF for inference. Non-text results and generic labels (`txt`, `randomtxt`, `unknown`, `empty`, `undefined`) are discarded. Other labels are [normalized](#normalization-contract) and [refined](#label-refinement).
3. Heuristics run when Magika is disabled or yields no usable result. Empty labels and `text` leave the language unresolved.

### Makefile and note boundaries

A `target:` followed by tab-indented lines qualifies as a Makefile when each recipe names a known tool, uses shell syntax (a flag, path, variable, or operator), or uses a lowercase tool with plain arguments such as `zig build`. A recipe such as `@echo Building the app` can print a sentence. Stack traces, assembly, and other tab-indented code keep their own labels. Distinct Make syntax such as `vpath`, a standalone `$(info ...)`, a `.mk` include, or a closed `define` block suffices on its own. Continued lines and `override` assignments require a target with command-shaped recipes.

These rules also distinguish notes that Magika can label as Makefiles.

- Chat transcripts and labeled notes contain only `name: text` lines. Detection drops the Makefile label when every value reads as prose.
- A capitalized label such as `Agenda:` followed by indented sentences or short items resolves to Markdown when the sample lacks prerequisites, a second target, directives, and command syntax. `Groceries:` over `flour sugar eggs` is a note. Lowercase `groceries:`, uppercase `ALL:`, and `Build:` over `zig build` retain the Makefile reading.
- A README example keeps its document label when a capitalized label such as `Install:` follows a Markdown heading or when its only label is `Example:` or `Steps:`.

### Python and Rust source boundaries

Python compound statements (`if`, `for`, or `def` headers followed by indented bodies) can resemble targets with tabbed recipes as well. A body keeps its Python label while its sampled lines are consistently Python-shaped. Unrelated targets, Make directives, unquoted shell variables, or command recipes anywhere in the sample disqualify it. An explicit source shebang takes precedence.

A Python definition needs an identifier, then the parameter list for a function or optional bases for a class, and a closing colon. Type parameters such as `[T]` and function return annotations are accepted. Unclosed brackets continue the header on the next line. Adjacent bare operands such as `(room 4)` are rejected. The same check protects compound-body detection from prose such as `def foo(bar) is broken: see the log`. See [Python header checks](../crates/localpaste_core/src/detection/python.rs).

A leading Rust `fn` or `impl` item with an opening brace avoids relying on a model to recognize a lone function. Blank lines, line comments, attributes, and imports can precede the item. The item needs evidence such as `&` parameters, a `self` receiver, a `->` return type, a `::` path, `let mut`, a macro call, or the `impl` keyword. Prose quoting a signature or following it as an unindented sentence fails this check. Rust-like languages such as Gleam can still match this rule. See [Rust item checks](../crates/localpaste_core/src/detection/rust.rs).

Magika shares one lazily initialized model session. The GUI backend and server call `prewarm()` at startup so the first save can use the loaded session.

## Normalization contract

Normalization maps legacy aliases and user-entered variants to stable labels (examples):

- `csharp`, `c#` -> `cs`
- `c++` -> `cpp`
- `bash`, `sh`, `zsh` -> `shell`
- `pwsh`, `ps1` -> `powershell`
- `yml` -> `yaml`
- `js` -> `javascript`
- `ts` -> `typescript`
- `md` -> `markdown`
- `tex` -> `latex`
- `restructuredtext`, `restructured text` -> `rst`
- `plaintext`, `plain text`, `plain`, `txt` -> `text`

Unknown values pass through in lowercase. `jsonl` keeps its own format and language filter. See the full alias table in [`canonicalize`](../crates/localpaste_core/src/detection/canonical.rs).

The GUI language picker stores the values in [`MANUAL_LANGUAGE_OPTIONS`](../crates/localpaste_core/src/detection/canonical.rs). The HTTP API stores a supplied language as sent. Language filters, syntax lookup, and export normalize the stored value on use.

## Filter and search semantics

LocalPaste derives a kind, a short handle, and search terms from the stored language and a sample of up to 64 KiB and 256 lines of the trimmed body. If the byte cap cuts a line short, the sample ends at the previous line break when one exists. The classifier uses local structural rules and heuristics. See [semantic derivation](../crates/localpaste_core/src/semantic.rs). The `pastes_meta` index stores the derived values and rebuilds them under the [storage projection repair policy](storage.md#compatibility-policy). The stored label and lock remain intact.

Structural evidence can override the label when assigning a kind. A runtime header, command sequence, or Python definition can identify a mislabeled technical paste. A note stored as Shell or Makefile, a Makefile-labeled chat transcript, or a JavaScript-labeled sentence with `let` and `function` can still derive the Document kind.

### Shell commands and transcripts

A command-led paste starts with a recognized executable such as `git`, `cargo`, `npm`, `grep`, `rsync`, or `ffmpeg`, or a setup builtin such as `cd`, `export`, `source`, or `set`. Common words such as `find`, `cat`, and `open` are excluded. Unquoted function words, contractions, and sentence-ending punctuation indicate prose even alongside flags, paths, or operators. Quoted arguments and Git ranges such as `main..` bypass that check. Git needs a recognized subcommand or explicit shell syntax. A setup builtin with plain operands, such as `cd repo`, needs a following command. See the [shell command rules](../crates/localpaste_core/src/semantic/commands.rs).

`echo` and `printf` accept messages that start with a capital letter, quote, or variable expansion. A leading pronoun such as `I` and lowercase prose such as `echo chamber is a common expression` fail the standalone check. A separate non-setup command such as `git pull` lets `echo` or `printf` print any message in the same script.

Shell control lines count as commands in balanced blocks when their headers have a loop variable or a condition without English grammar. This covers `for`, `while`, `if`, and `case`. A paste that consists of one `for` loop can run unlisted tools in its body. Nested blocks must still close in order. Unprompted prose after the leading command turns the result into a note. A leading `$ ` or `% ` prompt keeps command output together as a transcript. For example, use `$ git status` when the next line reads `nothing to commit, working tree clean`.

### Paste kinds

- **Document.** Markdown, reStructuredText, LaTeX, and unlabeled prose, meaning several words that are mostly letters with little punctuation. A Markdown label alone is not enough. The body must read as a document. A document can quote code, commands, or log lines without changing kind: `The --release option optimizes the build.` is a Document, and so is a Markdown note headed `# Log notes` that quotes an `[INFO]` line. A matched standalone fence has a Markdown language label and derives its kind from its contents. In a backtick fence, another backtick anywhere in the opening info string disqualifies the block. A `python` or `sh` fence is Code, a `json` fence is Config, a `text` fence holding log output is a Log, and a `text` fence holding prose is a Document. A fence surrounded by prose, or one that wraps Markdown, stays a Document.
- **Code.** Source in a recognized programming language, bodies that lead with a command, and shell command sequences, including loops and conditionals. `git rev-parse HEAD` and `cd repo && git status` are Code, with handles such as `git rev-parse`. A note that mentions `git` halfway through is not, and neither is `cargo build takes forever on my laptop` or a commit message whose subject reads like a command but whose body is prose.
- **Config.** JSON, JSONL, YAML, TOML, XML, Dockerfile, and Makefile content, plus unlabeled `key: value` bodies using well-known keys such as `name`, `model`, or `image`.
- **Log.** Runtime output, recognized by line structure rather than vocabulary, so a note that mentions a panic, a stack trace, or an error budget stays a Document. The recognized shapes are:
  - Timestamped lines. A line counts when it starts with a timestamp that includes seconds: a date and time such as `2026-10-10T06:00:01Z`, `2026-10-10 06:00:01.123`, or `2026/10/10 06:00:01+02:00`, with an optional fraction and zone and optionally in brackets, or syslog's `Oct 10 06:00:01`. At least half of the unindented lines must start with one, so indented stack frames do not count against a log, and a single stamped line needs a spaced uppercase or bracketed level after the timestamp, such as ` INFO ` or `[INFO]`. A comma or tab right after the timestamp marks a record field, so a CSV or TSV whose first column is a time stays Other, and a date without seconds is not a timestamp. The one comma that belongs to the timestamp is the one Python logging and log4j print before milliseconds: exactly three digits followed by the message or a closing bracket, as in `2026-10-10 06:00:01,423 INFO Starting`. A row such as `2026-10-10 06:00:01,42` or one ending in `,423` is a record.
  - Level prefixes include `[INFO] Server started`, `INFO Starting the server`, `INFO:root:Starting`, npm's `npm ERR!` and `npm WARN`, and yarn output. Lowercase levels also occur in prose and mappings. Two or more at the start of a paste need a tool-specific clue such as a `yarn` banner, a progress step (`[1/4]`), an ellipsis (`info Fetching packages...`), or a diagnostic with a second label or backtick span (`error: unable to open file: /tmp/x`, ``warning: unused import `std::io` ``). A single token or quoted value after a key gives no such clue. For example, `error: /var/log/error.log` and `info: /var/log/info.log` together stay a mapping. After a timestamp, lowercase levels count as ordinary output.
  - A Rust panic header that leads the paste, alone or after Cargo's status lines (`Compiling demo v0.1.0`, `Updating crates.io index`), whatever follows it. A panic elsewhere in the paste is crash output, below.
  - rustc diagnostics such as `error[E0308]: mismatched types` followed by a `-->` location, and Java stack traces with an `at Class.method(File.java:12)` frame.
  - Crash output can follow service logs, training output or a shell or Python prompt. A REPL session ending in a traceback counts as Log even with a leading `$ ` prompt. The crash must include one of the following.
    - A Python traceback includes the `Traceback (most recent call last):` header, a `File "...", line N` frame and an exception line. It can include chained tracebacks.
    - A Rust panic includes the `thread 'main' panicked at src/main.rs:4:5:` header, the next line if the header ends in `:`, and everything through the last `note: `, `stack backtrace:` or Cargo `error: process didn't exit successfully` line. Without supporting output, a quoted header in the middle of a paste is insufficient.
    - Process termination includes fatal signals (`Segmentation fault (core dumped)`, `Segmentation fault: 11`, `zsh: segmentation fault  ./a.out`, `Killed`) and exit reports (`exit code 1`, `exit status 2`, `Process finished with exit code 1`).
  - Lines outside the crash must also be output. Python definitions and imports or Rust items keep a program with a quoted failure in Code. Frame source and commands typed after `>>> ` belong to the output. A `#` comment, a question, first- or second-person commentary or an English sentence ending in `.`, `!` or `:` can make a bug report a Document. A status like `Starting server on port 8080` passes, but `Saved the checkpoint to disk.` reads as a note. Prompts, progress ellipses and labeled output such as `UserWarning: ...` or `wandb: ...` are exempt.

  Runtime structure overrides an incidental Code, Config, or Markdown label, including a locked one.
- **Link.** A body that is a single URL. `https://example.com/docs` is a Link with the handle `example.com`.
- **Short.** A paste without a language whose content is below the [auto-detection minimum](#detection-flow). A few words are too little evidence to tell a note from a command or a mapping, so the rules above do not guess a kind for it: `hello new paste`, `if ready:` over an indented `result = 1`, `def main():` over an indented `pass`, and `debug: True` over `trace: False` are all Short, and so is an empty paste. Two shapes are certain at any length and keep their kinds: a single URL is a Link, and runtime output that the structural Log shapes recognize on their own is a Log, such as a timestamped line with a level (`2026-10-10 06:00:01 INFO starting scheduler`), a Rust panic header, or `Segmentation fault (core dumped)`. A single level-prefixed line without a timestamp, such as `[INFO] Server started`, is Short. A short paste with a language, whether the user picked it, an API create supplied it, or an older row holds a locked label, keeps the kind its language gives, so `fn main() {}` stored as Rust is Code and a short note stored as plain text is a Document. Once an edit brings the content to the minimum, the rules above classify it.
- **Other.** Everything else the rules above do not claim: hexadecimal blobs, delimited tables such as TSV, and a single word such as `hi` stored as plain text.

The sidebar collections Documents, Code, Config, Logs, Links, and Short filter on these kinds. Language, title, and tags can also place a paste in Code, Config, Logs, or Links, so a paste named `deploy.log` appears under Logs even when its body is unremarkable, and a paste of kind Other or Short appears in none of those four unless that metadata points to one. Short lists exactly the pastes of kind Short. A Log appears only under Logs. A Document appears under Documents unless an explicit signal (a file suffix, a command-style, `Dockerfile`, `Makefile`, or URL title, a language label, or a whole-word tag) moves it to Code, Config, Logs, or Links, so a note titled `holographic otter` is not mistaken for a log.

### Handles

The sidebar tooltip and metadata search use a handle of up to 48 characters. The first matching rule wins.

1. A Rust, Python, JavaScript, TypeScript or Go definition uses its keyword and name. Qualifiers and receivers drop out, so `pub(crate) fn helper`, `async def fetch` and `func (s *Server) Handle` become `fn helper`, `def fetch` and `func Handle`. JavaScript and TypeScript keep `export`, as in `export function load`.
2. A leading command uses the command and its first operand, such as `git rev-parse` or `cd ~/projects/app`.
3. An exact match for a known config key uses the key and its value, such as `model gpt-4`. A sentence like `service is down: restart it` does not match.
4. A single URL uses the host.
5. For a Log, take the first two terms in reading order from the first line with a spaced uppercase or bracketed level. For example, `2026-10-09T14:02:11.384Z  INFO checkout::api: POST /v1/orders` gives `info checkout::api`. Lowercase `error:` or `warning:` diagnostics do not qualify.
6. Otherwise, use the first two search terms.

Command operands and config values keep up to 24 characters. The parser strips surrounding quotes and a trailing comma. It stops at the first character outside letters, digits and `_ - . : / \\ ~ @ + ,`. This keeps the accents in `café-münchen-projekt`, leaves `ls *.txt` with just `ls`, and stops before assigned values, so `export API_KEY=...` gives `export API_KEY`.

A command operand ends at whitespace. Config values can contain spaces, which collapse to one. For example, `name: My Project # prod` gives `name My Project`. The limit keeps whole words unless the first word alone is too long. Both limits count characters.

### Search terms

LocalPaste keeps up to four terms from the sample, favoring repeated words and identifiers.

- Letters and digits from any script can appear alongside `_`, `-`, `:` and `.`. Other punctuation, symbols and emoji separate terms. `naïve café ☕` yields `naïve` and `café`. A run without spaces such as `日本語` counts as one token.
- Unicode lowercase mapping turns `ÉCOLE` into `école`. Trimming removes leading and trailing periods, colons and hyphens, so `--release` becomes `release`. Underscores and internal punctuation survive in terms such as `__init__`, `localpaste.rs` and `hash_map::entry`.
- Trimmed terms must have 3 to 48 characters. Longer tokens are omitted from terms and handles. Stopwords include `http`, `https` and `www`.
- At least one letter must remain besides the ISO 8601 `T` between digits or the final UTC `Z` after a digit. Timestamps, `1.2.3` and `127.0.0.1` do not qualify. `E0308`, `v1.2`, `node-04`, `t3.micro` and `client.rs:212:38` do. Body search still finds strings excluded from metadata.

### Search matching and ranking

The sidebar and paste picker offer Title, Metadata, Body, and the default All fields scope.

Metadata search matches titles, tags, stored language, handles, terms, and the kind labels Code, Config, Log, and Link. It scores both the full query and its parts. Parts split at characters other than letters, digits, `_`, and `-`. The scorer skips repeats and parts shorter than two characters. Case-insensitive matching trims edge punctuation and lowercases each part, so `--release`, `Note:`, and `Café` can match the terms `release`, `note`, and `café`. Case-sensitive matching trims parts and uses the stored case.

The language filter always compares [normalized labels](#normalization-contract), so `cs` also lists pastes stored as `csharp`. Case-insensitive free-text search checks language aliases too. Case-sensitive free-text search compares substrings of the stored label.

Title and Body scopes match literal substrings in the relevant field. In case-insensitive mode, an ASCII lowercase query folds ASCII letters. Other queries use Unicode lowercasing. The All scope combines literal body hits with metadata scoring. It suppresses derived terms and kind labels when the body matches or case-sensitive mode is enabled. The paste picker builds excerpts for literal body hits in the All fields and Body scopes from the body in the same read snapshot used for ranking.

Search applies filters before ranking. The search keeps the best rows up to the limit and returns them by descending score and then most recent update. See the [CLI search examples](cli-gui-workflows.md#search-and-retrieve-pastes) and [read paths](architecture.md#read-and-write-paths).

## Text export extensions

[`preferred_extension`](../crates/localpaste_core/src/detection/extensions.rs) supplies the extension independently of grammar support. Zig, CSV, TSV, JSON Lines, Markdown, reStructuredText, and LaTeX export as `.zig`, `.csv`, `.tsv`, `.jsonl`, `.md`, `.rst`, and `.tex`. Unknown formats use `.txt`. Export writes the current editor content unchanged.

## GUI highlight resolution

![YAML, SQL, Markdown, and shell pastes highlighted in the editor, each with its detected language in the toolbar](../assets/screenshots/highlighting.png)

The editor normalizes the language label and then chooses a syntect grammar. JSON Lines shares JSON highlighting. Markdown uses the [LocalPaste grammar](dev/highlighting.md#markdown-grammar), and `text` and its aliases render as plain text. The remaining labels use this lookup order.

1. exact syntax name
2. exact extension
3. case-insensitive name
4. normalized-name match (alphanumeric only)
5. case-insensitive extension scan
6. explicit fallback candidates for known mismatches
7. plain text

The fallback table is deliberately small. A few high-priority labels borrow a nearby grammar (for example `typescript`, `toml`, and `powershell`), but labels without a bundled grammar, such as `zig`, `kotlin`, and `dart`, render as plain text rather than with misleading tokenization. Their metadata labels stay visible in filters and export.

The lookup order and fallback candidates are in [`syntax.rs`](../crates/localpaste_gui/src/app/highlight/syntax.rs).

## Virtual editor async highlight flow

At 256 KiB or more, the active editor stops highlighting. The toolbar, sidebar, picker, Diff candidate list, and History version list display `plain` at this size. The stored language stays available for filters and export. See [highlight request handling](dev/highlighting.md#requests).

## Label refinement

Magika may report a structured format for a note, header, or prose. LocalPaste [checks the body](../crates/localpaste_core/src/detection/mod.rs) before accepting the label.

- Markdown labels on wholly technical text may be replaced. A shell sequence or Makefile-shaped body can resolve to `shell`, structured runtime output to `log`, and Python source to `python`.
- Makefile: uses the [compound Python and note rules](#detection-flow) to distinguish source and prose.
- Python: dropped when prose or Markdown document evidence contradicts the label, including invalid `def` or `class` headings.
- YAML: requires a document marker, nested indentation, flow collections, block scalars, anchors, structured sequence items, or multiple config-shaped flat mappings. Single-line and prose-like mappings also match notes, logs, and email or HTTP headers.
- SCSS: relabeled CSS when the body has no SCSS-specific syntax.
- gitattributes: requires a path pattern with attribute tokens or recognized attribute assignments, so short clipboard prose does not qualify.
- Batch: rejected for prose such as a sentence beginning with `set`, `export`, or `source` whose arguments lack setup-command structure (an assignment, option, or path operand as checked by `setup_command_is_valid`), or one with `in`, `at`, or `by` before a later path. A stored Batch label on such prose derives the Document kind.
- JSON and JSON Lines: Magika can assign either label to a single value or a record stream. Multiple valid line records identify `jsonl`.

## Validation targets

Run core detection, classification, and search tests from the workspace root. The first run enables Magika. The second exercises the build without it.

```bash
cargo test --locked -p localpaste_core --all-features --lib -- detection:: semantic:: db::paste::helpers::tests db::paste::search_tests
cargo test --locked -p localpaste_core --no-default-features --lib -- detection:: semantic:: db::paste::helpers::tests db::paste::search_tests
```

For editor or grammar changes, run the [GUI highlight tests](dev/highlighting.md#tracing-and-validation).
