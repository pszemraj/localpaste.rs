# Language Detection and Highlighting

Language detection supplies a stored label for highlighting and export. Search and smart collections also use [metadata derived from the paste](#filter-and-search-semantics).

## Feature topology

- `localpaste_core` keeps `magika` as opt-in (`default = []`).
- `localpaste_gui` and `localpaste_server` enable `magika` by default.
- `localpaste_cli` sends content to the HTTP API, which runs the same detector in the GUI and headless server.

Magika builds download ONNX Runtime binaries. [`MAGIKA_FORCE_CPU`](config_reference.env) controls provider selection. The GUI backend and server call `prewarm()` at startup to load the shared model session.

Disable the binary crate's default features to try heuristic-only detection in a [disposable run](dev/devlog.md#build-and-run).

```bash
(
set -e
DB_PATH=$(mktemp -d)
export DB_PATH BIND=127.0.0.1:0
cargo run -p localpaste_gui --bin localpaste-gui --no-default-features
# To run the headless server instead, replace the preceding command with
# cargo run -p localpaste_server --bin localpaste --no-default-features
)
```

## Detection flow

The toolbar and Properties show your language **setting**. With **Auto** selected, read the **result** on the sidebar row. For example, the selector can say **Auto** while the row says `rust` and the editor highlights Rust. An unresolved paste shows `auto` in the list. Large pastes use the [plain-text display](#plain-text-threshold).

[Auto detection](../crates/localpaste_core/src/detection/mod.rs) requires at least 64 Unicode characters after trimming. A detected label can change on subsequent content edits. Renaming a paste or editing its tags preserves the label. Pick a language or **Plain text** to pin that choice. Existing pinned labels remain pinned, including labels that an older release pinned automatically.

To unpin a language, select **Auto**. If you save only that change, the label clears until the next content edit. If you save a changed body at the same time, LocalPaste checks the new text immediately.

Auto checks the body in this order.

1. Structural rules recognize standalone Markdown fences, source shebangs, Python source, leading Rust items, colon-headed notes, Makefiles, [shell commands](#shell-commands-and-transcripts), familiar formats and [runtime output](#filter-and-search-semantics). An environment assignment followed by a command with explicit arguments remains a shell command. Grammatical prose and complete prompt templates in the body avoid incidental programming-language labels. Quoted chat tokens inside source code leave source detection in place.
2. With the `magika` feature, the model classifies the body with CRLF normalized to LF for inference. Non-text results and generic labels (`txt`, `randomtxt`, `unknown`, `empty`, `undefined`) are discarded. Other labels are [normalized](#normalization-contract) and [refined](#label-refinement).
3. Heuristics run when Magika is disabled or yields no usable result. Empty labels and `text` leave the language unresolved.

### API language settings

On [creation](architecture.md#creating-and-updating-a-paste), `language_is_manual` controls whether later edits can change the label.

| `language` | `language_is_manual` | Initial result |
| --- | --- | --- |
| Supplied | Omitted or `true` | Pin the supplied label. |
| Supplied | `false` | Use the supplied label until the next body edit. |
| Omitted | Omitted | Detect immediately in Auto. |
| Omitted | `true` | Detect immediately and pin the result, even if no label matches. |
| Omitted | `false` | Leave the label unset until the body changes. |

To unpin a language on update, send `{"language_is_manual":false}` without a `language` field. Including `content` in the same request triggers detection even if the text is unchanged. Otherwise the label clears until the next body edit.

### Makefile and note boundaries

A `target:` followed by tab-indented lines qualifies as a Makefile when each recipe names a known tool, uses shell syntax (a flag, path, variable, or operator), or uses a lowercase tool with plain arguments such as `zig build`. A recipe such as `@echo Building the app` can print a sentence. Stack traces, assembly, and other tab-indented code keep their own labels.

Distinct Make syntax such as `vpath`, a standalone `$(info ...)`, a `.mk` include, or a closed `define` block suffices on its own. Continued lines and `override` assignments require a target with command-shaped recipes.

These rules also distinguish notes that Magika can label as Makefiles.

- Chat transcripts and labeled notes contain only `name: text` lines. Detection drops the Makefile label when every value reads as prose.
- A capitalized label such as `Agenda:` followed by indented sentences or short items resolves to Markdown when the sample lacks prerequisites, a second target, directives, and command syntax. `Groceries:` over `flour sugar eggs` is a note. Lowercase `groceries:`, uppercase `ALL:`, and `Build:` over `zig build` retain the Makefile reading.
- A README example keeps its document label when a capitalized label such as `Install:` follows a Markdown heading or when its only label is `Example:` or `Steps:`.

### Python and Rust source boundaries

Python compound statements (`if`, `for`, or `def` headers followed by indented bodies) can resemble targets with tabbed recipes as well. A body keeps its Python label while its sampled lines are consistently Python-shaped. Unrelated targets, Make directives, unquoted shell variables, or command recipes anywhere in the sample disqualify it. An explicit source shebang takes precedence.

A Python definition needs an identifier, then the parameter list for a function or optional bases for a class, and a closing colon. Type parameters such as `[T]` and function return annotations are accepted. Unclosed brackets continue the header on the next line. Adjacent bare operands such as `(room 4)` are rejected. The same check protects compound-body detection from prose such as `def foo(bar) is broken: see the log`. See [Python header checks](../crates/localpaste_core/src/detection/python.rs).

A leading Rust `fn` or `impl` item with an opening brace avoids relying on a model to recognize a lone function. Blank lines, line comments, attributes, and imports can precede the item. The item needs evidence such as `&` parameters, a `self` receiver, a `->` return type, a `::` path, `let mut`, a macro call, or the `impl` keyword. Prose quoting a signature or following it as an unindented sentence fails this check. Rust-like languages such as Gleam can still match this rule. See [Rust item checks](../crates/localpaste_core/src/detection/rust.rs).

When a line comment reads like a sentence, the detector also checks the remaining lines for source in a language that uses that comment marker. For example, a Python `print(...)` or JavaScript `console.log(...)` can stand alongside a long comment. Fences and unmarked prose still provide document evidence.

## Normalization contract

LocalPaste normalizes aliases and user-entered variants to stable labels.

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

Normalization trims surrounding whitespace and lowercases ASCII letters in unknown labels. `jsonl` keeps its own format and language filter. See the full alias table in [`canonicalize`](../crates/localpaste_core/src/detection/canonical.rs).

The GUI language picker stores the values in [`MANUAL_LANGUAGE_OPTIONS`](../crates/localpaste_core/src/detection/canonical.rs). The HTTP API stores a supplied language as sent. Language filters, syntax lookup, and export normalize the stored value on use.

## Filter and search semantics

LocalPaste derives a kind, a short handle, and search terms from the stored language and a sample of up to 64 KiB and 256 lines of the trimmed body. If the byte cap cuts a line short, the sample ends at the previous line break when one exists. The [classifier](../crates/localpaste_core/src/semantic.rs) checks the full body for a standalone Markdown fence and samples [JSON Lines](#label-refinement) separately. See [startup repair](storage.md#startup-repair) for index rebuilds.

Structural evidence can override the label when assigning a kind. A runtime header, command sequence, or Python definition can identify a mislabeled technical paste. A note stored as Shell or Makefile, a Makefile-labeled chat transcript, or a JavaScript-labeled sentence with `let` and `function` can still derive the Document kind.

### Shell commands and transcripts

A command-led paste starts with a recognized executable such as `git`, `cargo`, `npm`, `grep`, `rsync`, or `ffmpeg`, or a setup builtin such as `cd`, `export`, `source`, or `set`. Training and serving commands such as `srun`, `accelerate launch`, and `vllm serve` also qualify, including when shell continuations span multiple lines. Common words such as `find`, `cat`, and `open` are excluded.

Unquoted function words, contractions, and sentence-ending punctuation indicate prose even alongside flags, paths, or operators. For example, `cargo build takes forever on my laptop` reads as prose. Quoted arguments and Git ranges such as `main..` bypass that check. Git needs a recognized subcommand or explicit shell syntax. [Setup commands](../crates/localpaste_core/src/semantic/commands.rs) accept assignments, options and paths depending on the builtin. A following command can disambiguate plain operands, as in `cd repo` followed by `git pull`. The detector joins escaped newlines before checking loop headers. A comment after `done` leaves the loop intact, while a `done` inside a comment cannot close it.

`echo` and `printf` accept messages that start with a capital letter, quote, or variable expansion. A leading pronoun such as `I` and lowercase prose such as `echo chamber is a common expression` fail the standalone check. A separate non-setup command such as `git pull` lets `echo` or `printf` print any message in the same script.

Shell control lines count as commands in balanced blocks when their headers have a loop variable or a condition without English grammar. This covers `for`, `while`, `if`, and `case`. A paste consisting of a complete list or arithmetic `for` loop can run unlisted tools in its body. The same applies to complete `while` or `until` loops with a test, a read or an arithmetic condition. Nested blocks must still close in order. A multiline quoted argument stays within its command. A here-document's body stays outside the block checks until its delimiter, including tab-indented delimiters for `<<-`. Unprompted prose after the leading command turns the result into a note. A leading `$ ` or `% ` prompt keeps command output together as a transcript. For example, use `$ git status` when the next line reads `nothing to commit, working tree clean`.

Command sequences can place an invocation in inline code after the prompt, as in ``$ `cargo test --workspace` ``, or put the prompt inside a Markdown block quote, as in `> $ cargo test --workspace --locked`.

### Paste kinds

- **Document.** Markdown, reStructuredText, LaTeX, BibTeX, diffs and unlabeled prose with several mostly alphabetic words and little punctuation. Classification checks the body even with a Markdown label. A note can quote code or logs and remain a Document, as in `The --release option optimizes the build.` or a `# Log notes` section quoting an `[INFO]` line.

  A standalone matched fence keeps its Markdown label but takes its kind from the contents. A `python` or `sh` fence is Code, a `json` fence is Config, and a `text` fence can contain a Log or a Document. A backtick in a backtick fence's opening info string disqualifies the block. Surrounding prose or a fence around Markdown keeps the Document kind.
- **Code.** Source in a recognized programming language, Jupyter notebooks, and [command-led bodies and shell sequences](#shell-commands-and-transcripts) such as `git rev-parse HEAD` and `cd repo && git status`. A command-like subject followed by a prose commit message still reads as prose.
- **Config.** JSON, JSONL, YAML, TOML, XML, Dockerfile, Makefile and dotenv content, plus unlabeled bodies made up of multiple configuration-shaped mappings.

  A single unlabeled assignment whose value reads like a sentence can still be a Document. For example, `LR=3e-4 worked best, with warmup of 500 steps` stays searchable as a note.
- **Log.** Runtime output with one of the following structures. Mentioning a panic or stack trace in prose leaves a note classified as a Document.
  - Timestamps with seconds must start at least half the unindented lines. Accepted forms include `2026-10-10T06:00:01Z`, `2026-10-10 06:00:01.123`, `2026/10/10 06:00:01+02:00` and syslog's `Oct 10 06:00:01`. Brackets are optional. A single timestamped line also needs a spaced uppercase or bracketed level, such as ` INFO ` or `[INFO]`.

    A tab or comma immediately after a timestamp usually indicates TSV or CSV data. Python logging and log4j use a comma before exactly three millisecond digits followed by a message or closing bracket, as in `2026-10-10 06:00:01,423 INFO Starting`. A row ending in `,42` or `,423` stays a record.
  - Level prefixes include `[INFO] Server started`, `INFO Starting the server`, `INFO:root:Starting`, npm's `npm ERR!` and `npm WARN`, and yarn output. Two or more leading lowercase levels need a tool-specific clue, such as a `yarn` banner, `[1/4]`, `info Fetching packages...`, `error: unable to open file: /tmp/x` or ``warning: unused import `std::io` ``. A single token or quoted value per key, as in `error: /var/log/error.log` and `info: /var/log/info.log`, stays a mapping. Lowercase levels after a timestamp count as ordinary output.
  - A Rust panic header that leads the paste, alone or after Cargo's status lines (`Compiling demo v0.1.0`, `Updating crates.io index`), whatever follows it. A panic elsewhere in the paste is crash output, below.
  - rustc diagnostics such as `error[E0308]: mismatched types` followed by a `-->` location, and Java stack traces with an `at Class.method(File.java:12)` frame.
  - Crash output can follow service logs, training output or a shell or Python prompt. A REPL session ending in a traceback counts as Log even with a leading `$ ` prompt. The crash must include one of the following.
    - A Python traceback includes the `Traceback (most recent call last):` header, a `File "...", line N` frame and an exception line. It can include chained tracebacks and PyTorch worker prefixes such as `[rank0]:`.
    - A Rust panic includes the `thread 'main' panicked at src/main.rs:4:5:` header, the next line if the header ends in `:`, and everything through the last `note: `, `stack backtrace:` or Cargo `error: process didn't exit successfully` line. Without supporting output, a quoted header in the middle of a paste is insufficient.
    - Process termination includes fatal signals (`Segmentation fault (core dumped)`, `Segmentation fault: 11`, `zsh: segmentation fault  ./a.out`, `Killed`) and exit reports (`exit code 1`, `exit status 2`, `Process finished with exit code 1`).
  - Lines outside the crash must also be output. Python definitions and imports or Rust items keep a program with a quoted failure in Code. Frame source and commands typed after `>>> ` belong to the output. A `#` comment, a question, first- or second-person commentary or an English sentence ending in `.`, `!` or `:` can make a bug report a Document. A status like `Starting server on port 8080` passes, but `Saved the checkpoint to disk.` reads as a note. Prompts, progress ellipses and labeled output such as `UserWarning: ...` or `wandb: ...` are exempt.

  Training output also qualifies when every line is a structured metric, progress meter, or epoch counter accompanied by output. Recognized formats include metrics separated by spaces, commas, pipes or dashes, labeled step counters, Hugging Face Trainer dictionaries with Python syntax, PyTorch and Keras epoch and batch meters, and tqdm progress bars with a percentage, completed/total count, and elapsed time. A note mentioning epochs or loss keeps its Document kind. Even with a stored `log` label, [recognized JSON Lines](#label-refinement) and complete JSON objects or arrays of up to 64 KiB count as Config. Other recognized runtime structures can override incidental Code, Config, or Markdown labels, including locked labels.
- **Link.** A sample with one nonblank line starting with `https://`, `http://` or `www.` qualifies unless the stored label is reStructuredText, LaTeX, BibTeX or Diff. `https://example.com/docs` is a Link with the handle `example.com`.
- **Short.** Unlabeled text below the [detection minimum](#detection-flow), including an empty paste, `hello new paste`, a two-line `def main():` with an indented `pass`, or `debug: True` over `trace: False`.

  An unlabeled single URL is a Link and dotenv assignments and valid JSON Lines are Config at any length. Structured training metrics, a timestamp with a level, a Rust panic header or `Segmentation fault (core dumped)` can qualify as a Log at any length. A lone `[INFO] Server started` stays Short. A stored language can determine the kind even for a short body. For example, `fn main() {}` labeled Rust is Code, and a short note labeled plain text is a Document.
- **Other.** Remaining content, including hexadecimal blobs, delimited tables such as TSV and a single word such as `hi` stored as plain text.

Open [Properties](dev/gui-notes.md#keyboard-and-navigation-contract) to see the saved paste's kind, handle and terms under **Derived retrieval**. The Short and Other filters match their respective kinds. Among content filters, a Log appears only under Logs.

A Document labeled Markdown, reStructuredText, LaTeX, BibTeX or Diff stays in Documents even if its title is `deploy.log`. For other Documents, a matching language, a whole word in a tag, or a specific title pattern can move the paste to Code, Config, Logs or Links. Title patterns include file suffixes, commands, URLs, `Dockerfile` and `Makefile`. For example, `deploy.log` qualifies for Logs while `holographic otter` does not.

The Code, Config, Logs and Links [collection filters](../crates/localpaste_gui/src/backend/collections.rs) also accept matching stored language labels and keywords in titles and tags for pastes outside Documents and Logs. Logs requires a whole keyword or a recognized file suffix, so `analog-fox` and `holographic-wolf` stay out of Logs. For example, metrics JSON with a stored `log` label appears in Config by kind and Logs by label.

### Handles

The sidebar tooltip and metadata search use a handle of up to 48 characters. The first matching rule wins.

1. A Rust, Python, JavaScript, TypeScript or Go definition uses its keyword and name. Qualifiers and receivers drop out, so `pub(crate) fn helper`, `async def fetch` and `func (s *Server) Handle` become `fn helper`, `def fetch` and `func Handle`. JavaScript and TypeScript keep `export`, as in `export function load`.
2. A leading command keeps its first argument, as in `git rev-parse` or `cd ~/projects/app`. If that argument starts with `-`, only the command remains, so `ls -la` gives `ls`.
3. An exact match for a known config key uses the key and its value, such as `model gpt-4`. A sentence like `service is down: restart it` does not match.
4. A URL at the start of the first nonblank line supplies the host, even if more lines follow.
5. For a Log, take the first two terms in reading order from the first line with a spaced uppercase or bracketed level. For example, `2026-10-09T14:02:11.384Z  INFO checkout::api: POST /v1/orders` gives `info checkout::api`. Lowercase `error:` or `warning:` diagnostics do not qualify.
6. Otherwise, use the first two search terms.

Command operands and config values keep up to 24 characters. The parser strips surrounding quotes and a trailing comma. It stops at the first character outside letters, digits and `_ - . : / \\ ~ @ + ,`. This keeps the accents in `café-münchen-projekt`, leaves `ls *.txt` with just `ls`, and stops before assigned values, so `export API_KEY=...` gives `export API_KEY`.

A command operand ends at whitespace. Config values can contain spaces, which collapse to one. For example, `name: My Project # prod` gives `name My Project`. The limit keeps whole words unless the first word alone is too long. Both limits count characters.

Derived metadata for dotenv assignments and AWS credentials profiles uses key names only, including inside a standalone Markdown fence. Quoted and unquoted values may contain spaces. For example, `SENSOR=Calibrated Value` contributes only `sensor`. An explicit `dotenv` label or standalone `dotenv` fence suppresses value metadata even when an assignment is incomplete. Shell snippets made up of assignments and exports also use variable names for terms.

In mixed scripts, LocalPaste omits values from recognized credential assignments such as `SERVICE_TOKEN`, `apiKey` and `access_token`, including typed declarations and names with deployment suffixes such as `OPENAI_API_KEY_PROD`. The same applies to authentication arguments such as `login(token=...)`, environment assignments such as `os.environ["HF_TOKEN"] = ...`, hyphenated config keys such as `api-key`, and HTTP `X-API-Key` and Basic or Bearer `Authorization` headers. Definitions and unrelated source lines can still contribute search terms. Ordinary names such as `pad_token_id` and `past_key_values` remain searchable. A value that may continue onto another line ends the metadata sample, including YAML credential block scalars. These rules affect handles and terms. Anyone with [API access](security.md#threat-model) can still search and read the full body.

### Search terms

LocalPaste keeps up to four terms from the sample, favoring repeated words and identifiers.

- Letters and digits from any script can appear alongside `_`, `-`, `:` and `.`. Other punctuation, symbols and emoji separate terms. `naïve café ☕` yields `naïve` and `café`. A run without spaces such as `日本語` counts as one token.
- Unicode lowercase mapping turns `ÉCOLE` into `école`. Trimming removes leading and trailing periods, colons and hyphens, so `--release` becomes `release`. Underscores and internal punctuation survive in terms such as `__init__`, `localpaste.rs` and `hash_map::entry`.
- Trimmed terms must have 3 to 48 characters. Longer tokens are omitted from search terms and handles built from those terms. A structured handle such as a function definition can retain a truncated prefix. Stopwords include `http`, `https` and `www`.
- At least one letter must remain besides the ISO 8601 `T` between digits or the final UTC `Z` after a digit. Timestamps, `1.2.3` and `127.0.0.1` do not qualify. `E0308`, `v1.2`, `node-04`, `t3.micro` and `client.rs:212:38` do. Body search still finds strings excluded from metadata.

### Search matching and ranking

The sidebar and paste picker offer Title, Metadata, Body, and the default All fields scope.

Metadata search uses the saved index to match titles, tags, stored language, derived handles and terms, and the kind labels Code, Config, Log, and Link. It scores both the full query and its parts. Parts split at characters other than letters, digits, `_`, and `-`. The scorer skips repeats and parts shorter than two characters. Case-insensitive matching trims edge punctuation and lowercases each part, so `--release`, `Note:`, and `Café` can match the terms `release`, `note`, and `café`. Case-sensitive Metadata search still matches derived fields. It trims query parts and compares handles and terms as stored and kind labels as displayed.

The language filter always compares [normalized labels](#normalization-contract), so `cs` also lists pastes stored as `csharp`. Case-insensitive free-text search checks language aliases too. Case-sensitive free-text search compares substrings of the stored label.

Title and Body scopes match substrings in the relevant field. Body also matches consecutive complete query words across whitespace such as line wraps. Punctuation around the phrase is fine, so `weight decay` finds `weight` at the end of one line followed by `decay,` on the next. In case-insensitive mode, literal matching folds ASCII letters for ASCII queries and uses Unicode lowercasing for other queries. Body can then match an accented Latin letter by its base letter, as in `café` and `cafe`.

In All fields, results appear in this order. Metadata uses the same priorities without the body matches.

1. Literal matches on whole words in the title. For titles the [name generator](../crates/localpaste_core/src/naming/mod.rs) could produce, the whole title must match. For example, `silver-torch` qualifies here for `silver-torch` but a search for `torch` alone gets no title priority.
2. Exact tag matches.
3. Substrings inside title words, such as `rag` in `storage notes`, except in generated names.
4. Literal body matches.
5. Body matches across whitespace or accent differences.
6. All distinct query words anywhere in the body, in any order. This applies to queries with at least two different words separated by whitespace and no punctuation except underscores. For example, `mistral generate` finds a Mistral snippet containing `model.generate()` even if other terms filled its metadata.
7. Other metadata matches.

Within each group, higher scores rank first, with more recently updated pastes breaking ties. In All fields, derived handles, terms and kind labels contribute only in case-insensitive mode and only for pastes without a body match. The paste picker builds body excerpts from the same read snapshot used for ranking. See [Find](dev/gui-notes.md#find) for in-editor matching.

Search applies filters before ranking and returns the best rows up to the limit. See the [CLI search examples](cli-gui-workflows.md#search-and-retrieve-pastes) and [read paths](architecture.md#read-and-write-paths).

## Text export extensions

[`preferred_extension`](../crates/localpaste_core/src/detection/extensions.rs) supplies the extension independently of grammar support. Zig, CSV, TSV, JSON Lines, Markdown, reStructuredText, and LaTeX export as `.zig`, `.csv`, `.tsv`, `.jsonl`, `.md`, `.rst`, and `.tex`.

The GUI appends the extension unless the title already ends in it, ignoring case. For Python, `train.PY` stays `train.PY` and `train.v2` becomes `train.v2.py`. With a `.txt` fallback, export preserves a suffix consisting of ASCII letters and digits and beginning with a letter, so an undetected `train.py` keeps its name and `llama-3.1 eval notes` becomes `llama-3.1 eval notes.txt`. Export writes the current editor content unchanged.

## GUI highlight resolution

![YAML and SQL above Markdown and shell, all highlighted with Auto selected in the toolbar](../assets/screenshots/highlighting.png)

The editor normalizes the language label and then chooses a syntect grammar. JSON Lines shares JSON highlighting. Markdown uses the [LocalPaste grammar](dev/highlighting.md#markdown-grammar), and `text` and its aliases render as plain text. The remaining labels use this lookup order.

1. exact syntax name
2. exact extension
3. case-insensitive name
4. normalized-name match (alphanumeric only)
5. case-insensitive extension scan
6. explicit fallback candidates for known mismatches
7. plain text

Fallbacks let labels such as `typescript`, `toml`, and `powershell` borrow a nearby grammar. Unsupported labels such as `zig`, `kotlin`, and `dart` render as plain text and keep their labels for filters and export.

The lookup order and fallback candidates are in [`syntax.rs`](../crates/localpaste_gui/src/app/highlight/syntax.rs).

## Plain-text threshold

At 256 KiB or more, the active editor stops highlighting. The sidebar, picker, Diff candidate list, and History version list display `plain` at this size. The toolbar keeps the editable language setting. The stored language stays available for filters and export. See [highlight request handling](dev/highlighting.md#requests).

## Label refinement

Magika may report a structured format for a note, header, or prose. LocalPaste [checks the body](../crates/localpaste_core/src/detection/mod.rs) before accepting the label.

- Markdown labels on wholly technical text may be replaced. A shell sequence or Makefile-shaped body can resolve to `shell`, structured runtime output to `log`, and Python source to `python`.
- Makefile detection uses the [target and recipe rules](#makefile-and-note-boundaries) to distinguish notes from build instructions and [checks for Python blocks](#python-and-rust-source-boundaries).
- LocalPaste drops a Python label when prose or Markdown structure contradicts it, including invalid `def` or `class` headings.
- YAML requires a document marker, nested indentation, flow collections, block scalars, anchors, structured sequence items, or multiple config-shaped flat mappings. A block scalar can start with a commented header such as `script: | # example` or `- >- # example`. Markdown fences inside its indented body count as data. Single-line and prose-like mappings also match notes, logs, and email or HTTP headers.
- An SCSS result becomes CSS when the body contains braces, a colon and either a semicolon or newline, and lacks SCSS-specific syntax such as nested selectors.
- A `gitattributes` label requires a path pattern with attribute tokens or recognized attribute assignments, so short clipboard prose does not qualify.
- LocalPaste recognizes reStructuredText by constructs such as `.. note::` directives and `.. _target:` hyperlink targets. An rST example inside a Markdown fence or multiline source string does not set the containing document's label. A setext-style heading also occurs in Markdown, so it alone does not determine the format.
- A recognized [shell command](#shell-commands-and-transcripts) keeps its shell label even if Magika predicts Batch. LocalPaste rejects a Batch label for prose such as `set timer for 10 minutes` or `source code is at https://example.com`. Even if the stored label is Batch, these notes count as Document.
- Magika can assign JSON or JSON Lines to a single value or a record stream. [JSON Lines detection](../crates/localpaste_core/src/detection/heuristic.rs) requires at least two nonblank lines, each a valid JSON object or array. It checks the first 64 KiB of trimmed text. If a record crosses that boundary, detection completes it only if the record itself fits in 64 KiB. Later records go unchecked.

## Validation targets

Run core detection, classification, and search tests from the workspace root. The first run enables Magika. The second exercises the build without it.

```bash
cargo test --locked -p localpaste_core --all-features --lib -- detection:: semantic:: db::paste::helpers::tests db::paste::search_tests db::tests::search_and_meta db::tests::search_ranking models::
cargo test --locked -p localpaste_core --no-default-features --lib -- detection:: semantic:: db::paste::helpers::tests db::paste::search_tests db::tests::search_and_meta db::tests::search_ranking models::
```

For editor or grammar changes, run the [GUI highlight tests](dev/highlighting.md#tracing-and-validation).
