# GUI Highlight Pipeline

[Grammar lookup and plain-text fallback](../language-detection.md#gui-highlight-resolution)

| Component | Responsibility |
| --- | --- |
| [`highlight_flow.rs`](../../crates/localpaste_gui/src/app/highlight_flow.rs) | request, staging, and apply lifecycle on the UI side |
| [`highlight/worker.rs`](../../crates/localpaste_gui/src/app/highlight/worker.rs) | the background worker and its incremental passes |
| [`highlight/reuse.rs`](../../crates/localpaste_gui/src/app/highlight/reuse.rs) | line hashing and cache alignment shared by the worker and its tests |
| [`virtual_ops_apply.rs`](../../crates/localpaste_gui/src/app/virtual_ops_apply.rs) | edit hint capture |
| [`ui/editor_panel.rs`](../../crates/localpaste_gui/src/app/ui/editor_panel.rs) | per-frame request dispatch and render selection |
| [`highlight/markdown.rs`](../../crates/localpaste_gui/src/app/highlight/markdown.rs) | Markdown grammar loading and theme mappings |
| [`app/mod.rs`](../../crates/localpaste_gui/src/app/mod.rs) | the `HIGHLIGHT_*` policy constants referenced below |

## Requests

At or above the [plain-rendering threshold](../language-detection.md#virtual-editor-async-highlight-flow), the editor clears pending, staged, and current highlight state and stops sending requests. An identical pending request or an exact current or staged render suppresses a duplicate request. Edits postpone requests during debounce only when work is pending or a render already exists, so the first request can go out immediately.

The debounce window depends on buffer size and edit size. A small edit, at most `HIGHLIGHT_TINY_EDIT_MAX_CHARS` inserted plus deleted characters across at most two lines, in a buffer below `HIGHLIGHT_DEBOUNCE_LARGE_BYTES` uses the short `HIGHLIGHT_DEBOUNCE_TINY` window. Every other edit uses `HIGHLIGHT_DEBOUNCE_MEDIUM`, or `HIGHLIGHT_DEBOUNCE_LARGE` once the buffer reaches the large size, which avoids snapshotting a large buffer on every keystroke.

A request carries a cheap clone of the editor's rope and the identity the UI needs to judge the reply: paste id, buffer epoch, revision, byte length, language hint, and theme key. It also names the newest render the UI already holds for the same paste, language, and theme, which is the base a patch may be applied to, and an optional edit hint. The buffer epoch identifies one lifetime of the editor buffer. Revision numbers restart when a paste is reloaded, so the same paste can legitimately show the same revision and length twice, and only the epoch distinguishes the replies.

## Edit hints

Each applied edit records a hint holding the start of the edit, the number of lines it touched, and the characters inserted and deleted. The start is a UTF-8 byte offset taken before the edit, not a character index. The worker maps it to a line through the rope, so line numbers agree with the editor's own lines: Ropey treats LF, CRLF, bare CR, VT, FF, NEL, and the Unicode line and paragraph separators as line breaks. The worker begins one byte before the offset, because an edit can move a CRLF boundary behind the edit position and the preceding line then needs to be rechecked.

Syntect grammars expect LF-terminated lines. A line ending in a bare CR, VT, FF, NEL, or a Unicode separator is given to the parser with that terminator replaced by LF, while LF and CRLF lines pass unchanged, and the resulting spans are mapped back onto the original bytes, including the terminator.

## Worker

The syntect worker drains its queue and processes the newest request. Grammars load lazily on the first request. The worker caches the last pass for one language and theme: for every line, the text hash, the byte length, the spans, and the parser and highlighter state at the end of the line. Changing language or theme discards the cache.

A syntect context with external backreferences, such as an open Markdown list or fence, copies its entire opening line. Consecutive equal end states share a copy. Onig compares capture regions by address, so states with backreferences compare unequal to their own copies. These lines must be parsed again.

The parser cache budget is the larger of `HIGHLIGHT_STATE_BUDGET_FLOOR` and the text length times `HIGHLIGHT_STATE_BYTES_PER_TEXT_BYTE`. The worker measures each distinct state before copying it. On overflow it clears the cache and finishes with the live parser, returning a full render. That pass cannot seed later patches. The next pass tries caching again.

Cached lines are reused in one of two ways. The single-edit fast path applies when the request's base matches the cache, the line count is unchanged, the revision is exactly one past the cached revision, and an edit hint is present. Lines before the hint are taken from the cache without inspection, and highlighting restarts at the edit line. Once past the lines the edit can touch, the first line whose hash and starting parser state both match the cache lets the worker take the remaining tail from the cache. A matching line inside the edit span proves nothing about the lines after it: indenting a block, for example, can leave a blank line in the middle unchanged.

Every other request takes the general path. Cached lines are aligned to the new text by matching the common prefix and suffix of line hashes, and each reused line keeps its original index. A line is reused only when its hash matches and the parser state entering it equals the state its original predecessor left. Without that check, deleting a line could splice on a suffix carrying the state of the deleted line, such as the state inside a removed Markdown code fence.

The worker replies with a patch when the request's base matches the cache, the line count is unchanged, and the changed range is smaller than the whole buffer. Otherwise it sends a full render that carries a best-effort changed range for the UI to use. The invariant behind both paths is that an incremental result must equal a cold parse of the same text, which the worker tests assert across CR, CRLF, and the Unicode separators.

## Staging and applying

A reply is first checked against the buffer epoch, and replies from a replaced buffer are dropped before they can touch pending or staged state. A reply that passes clears the matching pending marker even if validation then rejects it, so the same request can be retried rather than suppressed indefinitely.

A full render is staged unless it is no newer than the current or staged render for the same paste, language, and theme, or is older than the active text while a render is already displayed. A patch is merged into the staged render in place when that render is the patch's base, and otherwise into a copy of the displayed render when that is the base. A patch with an unknown base, a stale revision, or a mismatched line count is dropped, and the next request returns a full render.

A staged render is applied only while it still matches the active text by paste id, revision, and byte length, and is discarded otherwise. It is applied immediately when no render is displayed, and otherwise once the editor has been idle for `HIGHLIGHT_APPLY_IDLE`. This keeps colors stable while typing.

Between applies, the editor draws the render that matches the buffer exactly if it has one, and otherwise the latest render for the same paste, language, and theme even when it is slightly stale. The editor uses plain text if it has no suitable render. Applying a render evicts cached text layouts only for the lines it changed, taken from the merged patch ranges or from the render's changed range when its base lines up with the displayed render, and evicts everything when the context or line count differs or the base is unknown.

## Waking the UI

The worker holds a clone of the window's `egui::Context`, attached at startup, and calls `request_repaint` after queueing each reply. A request in flight therefore needs no polling timer. A worker without an attached context, as in headless tests, wakes nothing.

When the debounce window withholds a request, the editor panel records the instant the window ends, and the frame schedules its repaint for that instant so the request goes out on time instead of at the next input or caret blink. The record is cleared when the request is sent, when nothing is withheld, and once it has fired, so it cannot keep the app awake.

While a staged render is held back for `HIGHLIGHT_APPLY_IDLE`, the frame schedules a repaint for the end of the idle wait, measured from the last input, so the colors appear when typing stops. The end-of-frame scheduling for the debounce and idle waits is `highlight_repaint_after`, which returns the nearer deadline.

## Markdown grammar

The Markdown grammar loads its static rules from [`LocalPaste-Markdown.sublime-syntax`](../../crates/localpaste_gui/assets/LocalPaste-Markdown.sublime-syntax), and `settings()` in `highlight/markdown.rs` appends the list contexts when the grammar loads. They are generated because a backreference can repeat an item's exact whitespace but cannot turn a variable-width ordered marker into a column count or measure tab stops, so one set of contexts is produced for each content column an item can have. As in CommonMark, a tab advances to the next multiple of four columns, so a continuation line indented with spaces, tabs, or both stays in the item once it reaches that column. The default tab nesting of Obsidian and Logseq therefore stays list content rather than becoming indented code. Items nested by whole tab stops keep that leading whitespace through a backreference, and their continuation lines repeat it exactly.

A fence closes on the same delimiter character repeated at least as many times as in the opener. The body uses one code color without embedded-language highlighting.

- At the top level the closer accepts up to three spaces of indentation and no quote or list prefix. In a list, the three spaces are relative to the item.
- A quoted closer must match the opener's depth, up to six quote markers. A line with fewer markers ends the fence. A deeper quote stays code. The grammar does not recognize deeper openers.
- Footnote markers end at the reference or definition boundary. Inline code spans can cross lines within a paragraph or list item, ending at a blank line or interrupting block. Structural rules accept LF and CRLF.

At load time the module also appends scope mappings to every bundled theme so that Markdown structure stays readable: prose uses the theme's default foreground, code and link text use its string color, headings and fence or reference markers use its keyword color, and list and quote markers use its numeric-constant color.

## Tracing and validation

[`LOCALPASTE_HIGHLIGHT_TRACE=1`](gui-notes.md#runtime-flags) logs request, queue, drop, and apply events from the UI and a timing line for each worker pass, under the `localpaste_gui::highlight` target.

Run the GUI highlight tests for debounce, staging, repaint, grammar resolution, and parity between incremental and cold parsing.

```bash
cargo test --locked -p localpaste_gui --lib highlight
```

Follow the [manual verification checklist](gui-perf-protocol.md#manual-verification-checklist) for large-paste and typing changes. The [parser timing probe](gui-perf-protocol.md#headless-checks) measures inline-span scaling.
