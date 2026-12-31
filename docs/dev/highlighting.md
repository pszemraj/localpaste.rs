# GUI Highlight Pipeline

[Grammar lookup and plain-text fallback](../language-detection.md#gui-highlight-resolution)

| Component | Responsibility |
| --- | --- |
| [`highlight_flow.rs`](../../crates/localpaste_gui/src/app/highlight_flow.rs) | request, staging, and apply lifecycle on the UI side |
| [`highlight/worker.rs`](../../crates/localpaste_gui/src/app/highlight/worker.rs) | the background worker and its incremental passes |
| [`highlight/reuse.rs`](../../crates/localpaste_gui/src/app/highlight/reuse.rs) | line hashing and cache alignment shared by the worker and its tests |
| [`virtual_ops_apply.rs`](../../crates/localpaste_gui/src/app/virtual_ops_apply.rs) | edit hint capture |
| [`ui/editor_panel.rs`](../../crates/localpaste_gui/src/app/ui/editor_panel.rs) | requests and selection of the displayed render |
| [`highlight/markdown.rs`](../../crates/localpaste_gui/src/app/highlight/markdown.rs) | Markdown grammar loading and theme mappings |
| [`app/mod.rs`](../../crates/localpaste_gui/src/app/mod.rs) | the `HIGHLIGHT_*` policy constants referenced below |

## Requests

At or above the [plain-rendering threshold](../language-detection.md#plain-text-threshold), the editor clears pending, staged, and current highlight state and stops sending requests. Matching pending work and exact current or staged renders suppress duplicate requests. During debounce, edits postpone new requests only while work is pending or the editor has an applied render.

The debounce window depends on buffer size and edit size. A small edit, at most `HIGHLIGHT_TINY_EDIT_MAX_CHARS` inserted plus deleted characters across at most two lines, in a buffer below `HIGHLIGHT_DEBOUNCE_LARGE_BYTES` uses the short `HIGHLIGHT_DEBOUNCE_TINY` window. Every other edit uses `HIGHLIGHT_DEBOUNCE_MEDIUM`, or `HIGHLIGHT_DEBOUNCE_LARGE` once the buffer reaches the large size, which avoids snapshotting a large buffer on every keystroke.

A request holds a cheap clone of the editor rope, the paste ID, buffer epoch, revision, byte length, language hint, and theme key. It can include an edit hint and the revision and length of the newest render for that paste, language, and theme. Those values identify the base for a patch. The buffer epoch identifies one lifetime of the editor buffer. Revision numbers restart when a paste is reloaded, so the same paste can legitimately show the same revision and length twice, and only the epoch distinguishes the replies.

## Edit hints

Direct text replacements record the starting UTF-8 byte offset in the original text, the number of lines touched and the counts of inserted and deleted characters. Undo and Redo clear this hint. The worker maps the offset to a line through the same rope the editor uses. Ropey treats LF, CRLF, bare CR, VT, FF, NEL and the Unicode line and paragraph separators as line breaks. The worker begins one byte before the offset, because an edit can move a CRLF boundary behind the edit position and the preceding line then needs to be rechecked.

Syntect grammars expect LF-terminated lines. A line ending in a bare CR, VT, FF, NEL, or a Unicode separator is given to the parser with that terminator replaced by LF, while LF and CRLF lines pass unchanged, and the resulting spans are mapped back onto the original bytes, including the terminator.

## Worker

The syntect worker drains its queue and processes the newest request. Grammars load lazily on the first request. The worker caches the last pass for one language and theme: for every line, the text hash, the byte length, the spans, and the parser and highlighter state at the end of the line. Changing language or theme discards the cache.

A syntect context with external backreferences, such as an open Markdown list or fence, copies its entire opening line. Consecutive equal end states share a copy. Onig compares capture regions by address, so states with backreferences compare unequal to their own copies. When reuse requires comparing one of these states with its copy, the worker parses the line again.

The parser cache budget is the larger of `HIGHLIGHT_STATE_BUDGET_FLOOR` and the text length times `HIGHLIGHT_STATE_BYTES_PER_TEXT_BYTE`. The worker measures each distinct state before copying it. On overflow it clears the cache and finishes with the live parser, returning a full render. That pass cannot seed later patches. The next pass tries caching again.

The single-edit fast path requires a matching cache base, an unchanged line count, one revision since the cached render and an edit hint. The worker reuses earlier lines and resumes highlighting at the edit. It can reuse the remaining lines once the line hash and both starting states (parser and highlighter) match past the edit span. A blank line inside a block can stay unchanged even when the rest of the block is indented.

Every other request takes the general path. Cached lines are aligned to the new text by matching the common prefix and suffix of line hashes, and each reused line keeps its original index. Reuse requires a matching hash and matching parser and highlighter states at the start of the line. If the worker just reused the original predecessor, both states already match. Otherwise it checks them before reusing a line. This prevents a deleted Markdown fence from leaving the following lines styled as code.

The worker replies with a patch when the request's base matches the cache, the line count is unchanged, and the changed range is smaller than the whole buffer. Otherwise it sends a full render with a changed range when it can determine one. The invariant behind both paths is that an incremental result must equal a cold parse of the same text, which the worker tests assert across CR, CRLF, and the Unicode separators.

## Staging and applying

A reply is first checked against the buffer epoch, and replies from a replaced buffer are dropped before they can touch pending or staged state. A reply that passes clears the matching pending marker even if validation then rejects it, so the same request can be retried rather than suppressed indefinitely.

A full render is staged unless it is no newer than the current or staged render for the same paste, language, and theme, or is older than the active text while a render is already displayed. A patch is merged into the staged render in place when that render is the patch's base, and otherwise into a copy of the displayed render when that is the base. A patch with an unknown base, a stale revision, or a mismatched line count is dropped, and the next request returns a full render.

A staged render is applied only while it still matches the active text by paste id, revision, and byte length, and is discarded otherwise. It is applied immediately when no render is displayed, and otherwise after `HIGHLIGHT_APPLY_IDLE` without app input. Input events anywhere in the app and a held pointer button restart this wait. This keeps colors stable while typing.

Between applies, the editor keeps drawing the applied render for the same paste, language, and theme, even if the text has changed. It uses plain text when no matching applied render exists. Applying a render evicts cached text layouts only for the lines it changed, taken from the merged patch ranges or from the render's changed range when its base lines up with the displayed render, and evicts everything when the context or line count differs or the base is unknown. The renderer styles the visible Rope slice for each wrapped row and clips spans to valid UTF-8 boundaries.

## Waking the UI

Startup gives the worker an `egui::Context` clone. After a successful reply send, the worker requests a repaint. This delivers replies without polling. Headless workers can run without a context.

`highlight_repaint_after` schedules the earlier of two wakeups. Debounce wakes at the end of the edit window, and its deadline clears when the request is sent, unblocked, or due. A held render wakes once the app has been idle long enough.

## Markdown grammar

[Static Markdown rules](../../crates/localpaste_gui/assets/LocalPaste-Markdown.sublime-syntax) handle the base grammar. [`settings()`](../../crates/localpaste_gui/src/app/highlight/markdown.rs) generates list contexts for each possible content column. A backreference can repeat exact whitespace but cannot calculate the width of an ordered marker or expand tabs.

A tab advances to the next multiple of four columns. Continuation lines stay in the item once their spaces and tabs reach its content column. This keeps tab-nested lists from Obsidian and Logseq out of indented code blocks. For items nested by whole tab stops, a backreference requires continuation lines to repeat the leading whitespace exactly.

A fence closes on the same delimiter character repeated at least as many times as in the opener. The body uses one code color without embedded-language highlighting.

- At the top level the closer accepts up to three spaces of indentation and no quote or list prefix. In a list, the three spaces are relative to the item.
- A quoted closer must match the opener's depth, up to six quote markers. A line with fewer markers ends the fence. A deeper quote stays code. The grammar does not recognize deeper openers.
- Footnote markers end at the reference or definition boundary. Inline code spans can cross lines within a paragraph or list item, ending at a blank line or interrupting block. Structural rules accept LF and CRLF.

At load time the module also appends scope mappings to every bundled theme so that Markdown structure stays readable: prose uses the theme's default foreground, code and link text use its string color, headings and fence or reference markers use its keyword color, and list and quote markers use its numeric-constant color.

## Tracing and validation

Set [`LOCALPASTE_HIGHLIGHT_TRACE=1`](../config_reference.env) and enable info logging for `localpaste_gui::highlight` to see request, queue, drop, and apply events and timing for each worker pass.

Run the GUI highlight tests for debounce, staging, repaint, grammar resolution, and parity between incremental and cold parsing.

```bash
cargo test --locked -p localpaste_gui --lib highlight
```

For manual checks, use the [language fixtures](gui-notes.md#language-and-highlighting-checks) and [performance protocol](gui-perf-protocol.md).
