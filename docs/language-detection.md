# Language Detection And Highlighting

Language detection supplies a stored label for highlighting and export. Search and smart collections use [separate metadata derived from the paste](#filter-and-search-semantics).

## Feature topology

- `localpaste_core` keeps `magika` as opt-in (`default = []`).
- `localpaste_gui` and `localpaste_server` enable `magika` by default.
- `localpaste_cli` sends content to the API for detection by the GUI or server.

Magika builds download ONNX Runtime binaries. [`MAGIKA_FORCE_CPU`](config_reference.env) controls provider selection. To run detection without Magika, disable the binary crate's default features.

```bash
cargo run -p localpaste_gui --bin localpaste-gui --no-default-features
# Or run the headless server with the same fallback:
cargo run -p localpaste_server --bin localpaste --no-default-features
```

## Detection flow

[Auto detection](../crates/localpaste_core/src/detection/mod.rs) requires at least 64 trimmed Unicode characters and three non-blank lines. Content below either minimum stays unresolved. Selecting Auto clears the label and defers detection to the next content edit. For API creates without an explicit language, omitting `language_is_manual` detects immediately. Setting it to `false` defers detection. A concrete result sets `language_is_manual = true` and remains locked until the paste returns to Auto.

1. Structural overrides look for a standalone Markdown fence, a source shebang, Python compound statements, a leading Rust item, colon-headed notes, Makefiles, shell command sequences, and [runtime output](#filter-and-search-semantics).
2. With the `magika` feature, the model classifies the body with CRLF normalized to LF for inference. Non-text results and generic labels (`txt`, `randomtxt`, `unknown`, `empty`, `undefined`) are discarded. Other labels are [normalized](#normalization-contract) and [refined](#label-refinement).
3. The heuristic fallback runs when Magika yields no usable result. Empty labels and `text` leave the language unresolved.

Structural recognition is conservative where shapes overlap. A colon followed by indented lines can be a Makefile target, a Python compound statement, or a note, so each is accepted only when the whole sampled body supports it.

A `target:` line followed by tab-indented lines is claimed as a Makefile before model inference only when every indented line looks like a command: it names a known tool, uses a flag, path, variable, or shell operator, or it is a lowercase tool name followed by plain arguments, such as `zig build`. A recipe's `echo` line counts even when it prints a sentence, such as `@echo Building the app`. Makefiles for unfamiliar build tools therefore qualify, while stack traces, assembly, logs, and other tab-indented code keep their detected language. Distinctive Make syntax is enough on its own: `vpath`, a line that is one Make function call such as `$(info ...)`, `.mk` includes, and closed `define` blocks. Continued lines and `override` assignments count only alongside a target with command-shaped recipes.

Magika can assign a Makefile label to three document shapes.

- A chat transcript or labeled notes like `ana: the deploy failed again` and `bob: which step?` contain only `name: text` lines. When every value reads as English prose, detection discards the Makefile label.
- A colon-headed note such as `Agenda:` followed by indented sentences or short items resolves to Markdown when the sample lacks prerequisites, a second target, directives, and command syntax. Plain arguments alone are weak recipe evidence. A sentence-case label such as `Groceries:` above `flour sugar eggs` reads as a note, but `groceries:` still reads as a Makefile. A recipe that repeats the name of its target also keeps the Makefile reading, as with `Build:` above `zig build`. The lowercase `build:` and uppercase `ALL:` keep that reading too.
- A README section keeps its document label when a capitalized heading such as `Install:` sits below a Markdown heading or its only label is `Example:` or `Steps:`.

Unfamiliar Make syntax on its own keeps the Makefile label. Reclassifying it as a document requires evidence from the whole sample.

Python compound statements (`if`, `for`, or `def` headers followed by indented bodies) can resemble targets with tabbed recipes as well. A body keeps its Python label while its sampled lines are consistently Python-shaped. Unrelated targets, Make directives, unquoted shell variables, or command recipes anywhere in the sample disqualify it. An explicit source shebang takes precedence.

A `def` or `class` line counts as a Python definition, in detection and wherever a rule below looks for Python source, only in the shape Python requires: an identifier right after the keyword, then a function's parameter list or a class's optional bases, optionally after type parameters such as `[T]`, and the colon that ends the header, with only a `->` return annotation between a function's parameters and its colon. Whitespace between the name and header punctuation is allowed. A header whose brackets stay open at the end of the line continues on the next one. Simple groups of adjacent bare operands such as `(room 4)` are invalid. More complex expressions remain best-effort detection. A sentence such as `class is cancelled today: bring your notes` or `def foo(bar) is broken: see the log` therefore stays prose, including when indented reminders follow it. Compound-body anchors use the same `definition_header` check in [`detection/python.rs`](../crates/localpaste_core/src/detection/python.rs).

A lone Rust function such as `fn handle_request(input: &str) -> usize { ... }` has too few keywords for the heuristic scores, and Magika reports many such snippets as generic text and some, such as a function with a `where` clause or one returning an HTML string, as Swift or HCL. A paste is therefore labeled Rust before model inference when its first line, after blank lines, `//` comments, attributes, and `use` declarations, opens a `fn` item (with optional `pub`, `pub(crate)`, `const`, `async`, `unsafe`, or `extern` qualifiers and generics) or an `impl` block, a `{` opens a body, and the paste contains syntax that Zig, V, and Elixir, which also write `fn`, lack: a `->` return type, a `&` reference parameter or `self` receiver, a `::` path, `let mut`, a macro call such as `println!(`, or the `impl` header itself. Prose, Markdown, and log lines that quote a signature do not start with one, and an unindented sentence after the item marks a note rather than source. Rust-like languages that LocalPaste does not recognize, such as Gleam, are labeled Rust by the same rule. The check is `leading_item` in [`detection/rust.rs`](../crates/localpaste_core/src/detection/rust.rs).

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

Manual language picker values are defined centrally in `MANUAL_LANGUAGE_OPTIONS` and stored as normalized values.

## Filter and search semantics

LocalPaste [derives](../crates/localpaste_core/src/semantic.rs) a kind, a short handle, and search terms from a bounded leading sample of the body, ending on a full line, and the stored language. Derived values are persisted with the paste and rebuilt under the [storage projection repair policy](storage.md#compatibility-policy). The stored label and lock remain intact.

Structural evidence can override the label when assigning a kind. A runtime header, command sequence, or Python definition can identify a mislabeled technical paste. A note stored as Shell or Makefile, a Makefile-labeled chat transcript, or a JavaScript-labeled sentence with `let` and `function` can still derive the Document kind.

A command must lead the paste with a recognized executable, such as `git`, `cargo`, `npm`, `grep`, `rsync`, or `ffmpeg` (the `COMMANDS` list in `crates/localpaste_core/src/semantic/commands.rs` covers build, file, text, archive, and cloud tools, but omits words that routinely open English sentences, such as `find`, `cat`, `head`, `which`, `open`, `sort`, and `touch`), or the setup builtins `cd`, `export`, `source`, and `set`, and none of its unquoted words may read as English: a function word (an article, pronoun, preposition, auxiliary, conjunction, or question word such as `the`, `my`, `on`, `is`, or `why`), a contraction such as `doesn't`, or sentence-ending punctuation attached to a word. Two dots are not punctuation but a Git range, so `git log main..` is a command. Options, paths, numbers, and operators never outweigh that evidence, because sentences mention them too, while quoted text is skipped, so `echo 'this is a test'` stays a command. A `git` line must name one of Git's own subcommands, and a setup builtin with plain operands such as `cd repo` counts only when a command follows it.

The words that `echo` and `printf` print are a message, not prose evidence, in two cases. A message that opens as a sentence of its own, with a capital letter, a quote, or a `$` expansion, is printed text: `echo Hello, world!` and `echo It's done` are commands, while `echo chamber is a common expression` and `echo what Sam said` continue an English sentence in lowercase, and `echo I think so` starts with the pronoun `I`. A message of any wording is printed text in a script, meaning a paste in which a listed command other than `echo` or `printf` stands on its own, as recipes print sentences under a Makefile target: `git pull` followed by `echo done deploying the app` is a script. Setup builtins do not make a script, so `cd app` followed by `echo chamber is a common expression` stays a note. The trade-off is that a sentence beginning with `echo` and a capitalized name, such as `echo Sam's point about the deadline`, reads as a command.

Shell control lines count as command lines in a sequence: `for host in web1 web2; do`, `while read -r line; do`, `if [ -f .env ]; then`, `else`, `case "$1" in` with its `start) ... ;;` items, and the closing `done`, `fi`, and `esac`. They are recognized only when their blocks open and close in order and their headers have a loop variable or a condition without English grammar, so `if you see errors, call me` and `for the record, ...` are still prose. Commands inside a block must be command lines themselves, except in a paste that is entirely one `for` loop, whose body may run any tool.

A body that continues with a prose sentence after its leading command is a note quoting that command, unless a `$ ` or `% ` prompt marks it as a terminal transcript. Command lines and control lines are never that sentence. The trade-off is that a command followed by its unprompted output reads as a note when the output contains a sentence, so `git status` followed by `nothing to commit, working tree clean` needs the `$ ` prompt to stay Code.

The kinds:

- **Document.** Markdown, reStructuredText, LaTeX, and unlabeled prose, meaning several words that are mostly letters with little punctuation. A Markdown label alone is not enough. The body must read as a document. A document can quote code, commands, or log lines without changing kind: `The --release option optimizes the build.` is a Document, and so is a Markdown note headed `# Log notes` that quotes an `[INFO]` line. A standalone fence has a Markdown language label and derives its kind from its contents. A `python` or `sh` fence is Code, a `json` fence is Config, a `text` fence holding log output is a Log, and a `text` fence holding prose is a Document. A fence surrounded by prose, or one that wraps Markdown, stays a Document.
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

Metadata search matches titles, tags, stored language, handles, terms, and the kind labels Code, Config, Log, and Link. It scores both the full query and its parts. Parts split at characters other than letters, digits, `_`, and `-`. The scorer skips repeats and parts shorter than two characters. Case-insensitive matching trims edge punctuation and lowercases each part, so `--release`, `Note:`, and `Café` can match the terms `release`, `note`, and `café`. Case-sensitive matching trims parts and uses the stored case.

The language filter always compares [normalized labels](#normalization-contract), so `cs` also lists pastes stored as `csharp`. Case-insensitive free-text search checks language aliases too. Case-sensitive free-text search compares substrings of the stored label.

Title and Body scopes match literal substrings in the relevant field. In case-insensitive mode, an ASCII lowercase query folds ASCII letters. Other queries use Unicode lowercasing. The All scope combines literal body hits with metadata scoring. It suppresses derived terms and kind labels when the body matches or case-sensitive mode is enabled.

Search applies filters before ranking. Results sort by score and then most recent update before applying the limit. See the [CLI search examples](cli-gui-workflows.md#search-and-retrieve-pastes) and [GUI worker behavior](architecture.md#gui-save-pipeline).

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

For buffers of 256 KiB or more, [the editor draws plain text](dev/highlighting.md#staging-and-applying). Sidebar, paste picker, and Diff rows and History snapshots show `plain`. The stored language stays the same.

## Label refinement

Magika may report a structured format for a note, header, or prose. LocalPaste [checks the body](../crates/localpaste_core/src/detection/mod.rs) before accepting the label.

- Markdown: a label on a body that is wholly commands or a Makefile (relabeled `shell`), runtime output, or Python source is replaced by the matching language.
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

Run the [GUI highlight tests](dev/highlighting.md#tracing-and-validation) and the [manual language checks](dev/gui-notes.md#language-and-highlighting-checks) for editor or grammar changes.
