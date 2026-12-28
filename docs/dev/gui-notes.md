# GUI Notes

[Language detection and highlighting](../language-detection.md) | [Performance checks](gui-perf-protocol.md)

## Runtime flags

| Setting | Effect |
| --- | --- |
| `EGUI_INSPECTION=1` | Opt in to egui's inspection server at `127.0.0.1:5719` for widget-tree reads, clicks, typing, and screenshots through the egui MCP server. Inspection stays off when unset. Use a disposable `DB_PATH` and an unused API `PORT` when driving the app. Inspection actions change the running GUI and its database. |
| `LOCALPASTE_EDITOR_PERF_LOG=1` | Periodic local frame snapshots (`avg/p50/p95/p99/worst`) plus list/search and redo-cache counters. |
| `LOCALPASTE_BACKEND_PERF_LOG=1` | Local backend list/search cache hit/miss and latency logs. |
| `LOCALPASTE_EDITOR_INPUT_TRACE=1` | Virtual input routing trace. |
| `LOCALPASTE_HIGHLIGHT_TRACE=1` | Highlight request/apply/drop lifecycle trace. |
| `LOCALPASTE_LOG_FILE=<path>` | Append GUI tracing logs to a file (useful on Windows release builds where no console is shown). |
| `LOCALPASTE_LINUX_DESKTOP_ENTRY=force\|off` | Linux-only desktop-entry setup override. `force` writes the managed user entry. `off` (also `0`, `false`, `no`, `skip`, `disable`, `disabled`) disables desktop-entry setup for isolated probe or test launches. |
| `LOCALPASTE_NAV_PROBE_LOG=<path>` | Enables per-frame NDJSON navigation probe logging. |
| `LOCALPASTE_NAV_PROBE_SCENARIO=<id>` | Labels probe frames for runner assertions. |
| `LOCALPASTE_NAV_PROBE_SEED_TEXT=<text>`, `LOCALPASTE_NAV_PROBE_SEED_NAME=<name>`, `LOCALPASTE_NAV_PROBE_SEED_CURSOR=<char\|line:col>` | Seed the disposable in-memory probe paste and initial caret. |
| `LOCALPASTE_NAV_PROBE_FOCUS_EDITOR=1` | Requests initial virtual-editor focus until the active native window acquires it. Later focus changes follow normal app behavior. Only `1` and `true` enable it. |
| `LOCALPASTE_NAV_PROBE_CLEAR_SELECTION=1` | With probe logging enabled, clears the first loaded startup selection once while retaining sidebar rows, so native paste tests can exercise the no-open fallback. Later selection and paste follow normal app behavior. |
| `LOCALPASTE_NAV_PROBE_PYTHON=<path>` | Runner/assertion Python executable override. |

The four perf and trace flags accept `1`, `true`, `yes`, `on` and `0`, `false`, `no`, `off` (case-insensitive, whitespace trimmed). An unrecognized value logs a warning and counts as false.

## Keyboard and navigation contract

| Shortcut | Action |
| --- | --- |
| `Ctrl/Cmd+N` | New paste. |
| `Ctrl/Cmd+S` | Save content and metadata. |
| `Ctrl/Cmd+F` | Reopen the sidebar and focus search. Drag the resize edge or double-click it to collapse the sidebar, and drag from the left edge to reopen it. |
| `Ctrl/Cmd+K` or `Ctrl/Cmd+Shift+P` | Toggle the command palette. |
| `Ctrl/Cmd+Shift+K` | Toggle the paste picker. |
| `Ctrl/Cmd+I` | Toggle Properties. |
| `F1` | Toggle searchable shortcut help. |

On Windows and Linux, `Ctrl+Delete` deletes the selected paste outside text fields and popups. Delete means forward Delete. In the editor it deletes the next word, and `Ctrl+Backspace` deletes the preceding word. On macOS use `Cmd+Backspace` or `Cmd+Delete` to delete a paste. In text fields `Cmd+Backspace` deletes to the start of the line. The paste deletion chords do nothing while a popup is open. [Windows treats](https://github.com/emilk/egui/blob/0.36.2/crates/egui-winit/src/lib.rs) `Shift+Delete`, including `Ctrl+Shift+Delete`, as Cut and leaves the buffer alone without a selection. Linux retains forward word deletion for `Ctrl+Shift+Delete`.

In the focused editor, `Ctrl/Cmd+A/C/X/Z/Y` select all, copy, cut, undo, and redo. `Ctrl/Cmd+Shift+Z` also redoes. Undoing a deletion, cut, or selection replacement restores the text and its original selection direction. Undo keeps up to 500 steps and 8 MiB of inserted and removed text. The latest edit is always kept, even if it displaces all earlier steps.

- `Ctrl/Cmd+V` pastes into the focused editor or text field. Without a focused text input, it creates a paste and puts the caret after the text. Whitespace-only text raises a toast and creates nothing.
- `Ctrl/Cmd+Shift+V` pastes at the caret in the focused editor. Outside the editor, including the title and sidebar search, it appends on a new last line of the open paste or the paste whose load is pending. The top sidebar paste is the fallback when no paste is open. An empty store creates one. The palette, picker, and help route the text to their own queries.
- New, **Paste as new paste**, and unfocused paste replay follow-up input in order after the previous draft saves and the new body loads. Find refreshes before the caret moves to the end. Canceling or replacing the selection drops its queued input.

egui-winit delivers these chords as a Paste event without a V press. LocalPaste consumes the ordered `ModifiersChanged` events and stages each paste's chord before deferred picker, palette, or help input is split across frames. Releasing Ctrl/Cmd or Shift in the same native batch therefore preserves the routing above. Native deactivation clears the carried modifier state. The backend still rewrites `\r\n` in clipboard text to `\n`, so every clipboard paste stores LF line endings. Text saved through the API or CLI keeps its own.

Outside clicks, other inputs, discovery surfaces, and native deactivation release editor focus. Editor toolbar actions can preserve it. Deactivation applies earlier text and paste events first, keeps the selection, and ends any drag. The last native focus event in the frame decides ownership. While unfocused, `Ctrl/Cmd+C` still copies the editor selection if no other text input has focus. Click the editor to resume typing.

Uncommitted IME composition is canceled when the window deactivates or a discovery surface takes focus. This restores the displaced text and selection. A commit is one undoable replacement of the original selection.

IME surrounding-text deletion removes characters outside the selection or active preedit, preserving its text and direction. It records one undoable edit against the original text, so canceling or committing composition afterward never restores provisional text through Undo.

- `Up`/`Down` move the sidebar selection only as bare arrows while neither the editor nor a text input owns the keyboard and no overlay, combo list, or menu is open, so arrows pressed with a language popup open never switch pastes or save its type-ahead choice. If the selected paste is not in the visible list, the first press selects the first visible row. Arrows with `Ctrl`/`Alt`/`Shift`/`Cmd` stay with editor-selection semantics.
- `Tab` indents each selected line that has non-whitespace content by four spaces, and inserts four spaces at a single caret. `Shift+Tab` removes one leading tab or up to four spaces from each affected line. A partial single-line selection indents the whole line, directional selections survive indentation and undo/redo, and each indentation is one undo step.
- Shift-click and Shift-drag extend the editor selection from its existing anchor using the modifiers captured at mouse press, even if Shift is released before the mouse. Clicks on floating windows, including their edges, leave the underlying caret and selection untouched.
- Virtual wrapped-row navigation preserves wrap-boundary intent across vertical movement (boundary affinity handling).
- CRLF is one navigation boundary: Left/Right and shifted selection cross both characters without placing the caret between them. Edits and undo/redo keep the caret on a visible position and preserve unedited line endings.
- Over-wide glyph wrapping (emoji/CJK in very narrow viewports) consumes at least one glyph per row to avoid blank visual rows.
- A tab is drawn four spaces wide with no tab stops, and wrapping, column mapping, and vertical caret movement count it the same way, so a tab-indented line wraps inside the editor instead of running past its right edge.

## Navigation probe

The navigation probe writes per-frame NDJSON for native keyboard focus and caret checks: actual viewport and caret bounds, visible-caret status, Find focus, and scroll offset, so contracts assert visibility as well as cursor indices. The OS-specific runner scripts set the probe environment variables listed in [Runtime Flags](#runtime-flags). Set them directly only for local debugging or manual Wayland checks.

- Scenario contract: [nav_contract.json](nav_contract.json)
- Assertion checker: [../../tools/nav_probe_assert.py](../../tools/nav_probe_assert.py)
- Linux X11 runner: [../../tools/nav_probe_run_linux_x11.sh](../../tools/nav_probe_run_linux_x11.sh)
- macOS runner: [../../tools/nav_probe_run_macos.sh](../../tools/nav_probe_run_macos.sh), with the `paste_*` helper [../../tools/nav_probe_paste_macos.py](../../tools/nav_probe_paste_macos.py)
- Windows runner: [../../tools/nav_probe_run_windows.ps1](../../tools/nav_probe_run_windows.ps1)

For navigation scenarios each runner launches a disposable probe DB under `target/`, seeds the editor, waits for a probe frame showing virtual-editor keyboard focus, injects native key chords, and writes NDJSON evidence. The GUI process is terminated after the evidence frame by default (Windows `-GracefulShutdown` opts out), so normal window-close shutdown races cannot fail a probe run. Run a runner with `--help` (`Get-Help tools\nav_probe_run_windows.ps1` on Windows) for scenario selection, timing, and repeat options. `--list` (`-List` on Windows) prints the scenarios that would run. Windows runs also write a `*.manifest.json` beside the log, which `-Assert` verifies. `python tools/nav_probe_assert.py --help` lists the options for re-verifying a saved bundle.

Linux navigation scenarios require an X11 session and `xdotool`. Use the same probe environment variables to check Wayland manually, where compositor policy restricts synthetic input. The runner sets `LOCALPASTE_LINUX_DESKTOP_ENTRY=off` to keep desktop integration out of probe runs. It defaults to `LIBGL_ALWAYS_SOFTWARE=1` and `WGPU_BACKEND=gl` to avoid host GPU/EGL startup noise. Set either variable beforehand to override.

```bash
tools/nav_probe_run_linux_x11.sh --build --assert --only ctrl_home_from_middle
tools/nav_probe_run_linux_x11.sh --assert --summary
```

The opt-in Linux paste scenarios also require `xvfb-run`, `xauth`, `xclip`, and `xmessage`. Each scenario runs the GUI in a private Xvfb display on one CPU with a competing process. The runner uses a disposable database under `target/tmp/`, establishes an unsaved edit, then sends zero-delay native paste chords after switching windows or dismissing F1 help. It verifies the undo and redo contents and compares complete API records after reopening the store. Run all four with `--paste-only` or select one with `--only`.

```bash
tools/nav_probe_run_linux_x11.sh --build --paste-only --assert --summary
tools/nav_probe_run_linux_x11.sh --only paste_linux_repeat_after_switch --assert --summary
```

macOS automation requires Accessibility permission for the terminal running the script, because native key injection goes through the Swift/CoreGraphics helper built from `tools/nav_probe_macos_driver.swift`.

```bash
tools/nav_probe_run_macos.sh --build --assert --only cmd_up_from_middle --summary
tools/nav_probe_run_macos.sh --build --assert --summary
```

macOS `paste_*` scenarios use persisted fixtures and the `LocalPasteReview` test bundle, with a fresh temporary `DB_PATH`, unused port, and explicit `LP_SERVER`. The helper types and pastes through native events, reads bodies and metadata through the embedded API, and checks them again after restarting the GUI. App switch scenarios use `Cmd+Tab` and copy synthetic text from a new Safari window. Safari must already be running. Only that window is closed. Every clipboard item and representation is privately backed up and restored byte for byte, unless outside clipboard activity has superseded the test copy.

Use `--key-delay-ms 80` for a normal held chord or `--key-delay-ms 0` for rapid release. In paste scenarios this timing applies to the paste chord. Fixture selection, app switching, and other setup chords retain an 80 ms hold so zero-duration setup keys cannot prevent the tested paste from being reached. `--capture` pauses at each paste result so a screenshot can be taken: the runner writes `<log stem>.capture.json` beside the log with the scenario and isolated endpoint, and resumes when `<log stem>.continue` appears. Completed paste results are recorded alongside native frames in NDJSON, including full synthetic API readback and restart equality. An unmet native precondition remains a failed assertion. It is never silently replaced by an in-memory test. The no-open case uses the one-shot probe setup flag because ordinary startup automatically opens the first available paste.

Windows automation runs from Windows PowerShell 5.1 or PowerShell 7 and sends navigation chords through low-level `SendInput`. `-UseSendKeys` is a fallback for debugging the driver itself.

```powershell
tools\nav_probe_run_windows.ps1 -Build -Assert -Only ctrl_home_from_middle
tools\nav_probe_run_windows.ps1 -Build -Assert -Summary
```

Use `python tools/nav_probe_assert.py --check-spec docs/dev/nav_contract.json --windows-runner tools/nav_probe_run_windows.ps1 --self-test` to lint scenario ids, driver chord syntax, macOS key-code entries, Windows runner key support, and manifest-completeness checks without launching the GUI.

### Windows installer taskbar check

The GUI sets its process AppUserModelID to `io.github.pszemraj.localpaste` before opening its first window. The MSI uses the same identifier on the LocalPaste Start menu shortcut.

1. In a clean Windows profile, install the MSI. Launch LocalPaste from Start and check that its taskbar button shows the LocalPaste icon. Pin it to the taskbar, close it, and relaunch from the pin. Check that the window opens under that pin with one LocalPaste button.
2. In a separate profile, install the previous MSI and pin LocalPaste. Close the app and install the upgrade. Launch from the existing pin without re-pinning. Check the icon and button grouping, then launch from Start and confirm that it uses the same pin. If re-pinning changes the result, record both outcomes.

## Stable behavior notes

### Sidebar and filters

![Sidebar search for "infra" showing four matching pastes, with Dockerfile selected](../../assets/screenshots/sidebar-search.png)

The sidebar lists metadata for every paste, grouped by update time into Today, Yesterday, This Week, and Earlier. [Search results](../architecture.md#read-and-write-paths) use relevance order without date headers. Each row is a full-width click target with an ellipsized title and right-aligned language label, shared with the picker and Diff.

Selection and filter changes reveal the selected row and its date header, if applicable, once the resulting rows appear. Refreshes, saves, and renames under unchanged filters preserve manual scroll. A selection excluded by the current filters can be revealed when later filters include it.

Within each date group, gaps above the median receive extra vertical space up to 12 points, scaled by `(gap - median) / (gap + median)`. The calculation uses [the displayed rows](../../crates/localpaste_gui/src/app/ui/sidebar/list.rs) and ignores their absolute age. Space stays empty and unclickable. Search results and rows next to date headers have no extra gaps.

The scope menu and language filter split the row below search. The language filter appears once any paste has a language, offers **All languages**, and combines with [the smart filter](../language-detection.md#filter-and-search-semantics). Smart chips use three rows for time windows, content kinds, and Unfiled or Short. The rows wrap in a narrower sidebar and fit its default width at display scales from 100% to 200%. The minimum window fits six paste rows.

A refresh or empty result preserves unsaved work and the edit lock until saving completes. Selecting the active paste cancels a pending switch. A repeated load reply cannot overwrite an initialized draft.

The sidebar and open picker [refresh after a committed API write](../architecture.md#gui-save-pipeline), including body matches while the window is idle or unfocused. Regaining focus also refreshes if at least two seconds have passed since the last refresh. A 30-second poll serves as a fallback.

### Editor

Title, language, Apply, and up to three tag chips share the toolbar with Copy, Find, Diff, History, More, and Delete. More contains Copy Link, Duplicate, Export, and Properties. Clicking a tag searches the sidebar. Extra tags use a `+N` chip that shows all tags on hover and opens Properties. In a narrow editor the action group moves to a second row, then each group wraps as needed. Properties is non-modal and leaves the editor available.

Title changes commit on `Enter` or blur. `Escape` in the title, Properties Name, or Tags restores the value from when the field gained focus. Edits elsewhere stay dirty. Metadata saves include [the language](../language-detection.md#normalization-contract) only when it was edited, preserving a language detected while editing titles or tags.

The toolbar and Properties language menus support type-ahead. Typing a case-insensitive label prefix selects and reveals it. Whitespace is ignored, and symbols work in prefixes such as `c#` or `c+`. Repeating a character cycles through matching choices. For example, `p` cycles Perl, Plain text, and PowerShell. `a` selects Auto. An unmatched prefix keeps the choice. The buffer resets after one second of inactivity and when the menu closes. `Enter`, an outside click, or another input taking focus keeps the choice. `Escape` restores the opening choice, using the saved language if no draft change existed when the menu opened. A canceled type-ahead change does not save.

With no paste selected, the editor says **Select a paste from the sidebar** and shows [shortcut hints](#discovery-overlays-and-help).

Typing, paste, and navigation reveal the caret. Document jumps and Find center it. A different paste starts at the first line before any match reveal. Manual scroll stays until the next edit or navigation action. Virtual rows use zero vertical spacing so hit testing tracks rendered row height.

Dragging from the editor extends the selection beyond the viewport or window and autoscrolls until a document edge. Pressing below the last line anchors at EOF. Overlay clicks and the floating scrollbar preserve the selection. The scrollbar hit strip includes its expanded hover width and outer margin.

In a paste whose current language is Markdown (including the `md` alias), pasting a single HTTP(S) URL over a non-empty selection inserts `[selection](URL)` as one undoable edit. Escaping, inline code, and line-break handling live in `format_markdown_link`. Whitespace and line breaks at either end of the selection stay outside the brackets, so a triple-clicked line keeps its trailing newline. Other languages, empty or whitespace-only selections, selections that are themselves URLs, and non-URL clipboard text paste normally, so selecting the destination of an existing link and pasting a URL swaps it rather than nesting a new link.

### Search and paste picker

The sidebar and picker keep independent queries and scopes for the session. All fields is the default, alongside Title, Metadata, and Body. An open scope menu owns arrows, `Enter`, and `Escape`. These keys change or keep the scope without activating results. Opening discovery closes any open menu.

Sidebar scope changes keep the prior rows and reading position until results arrive. Empty results show `No matching pastes` or `No pastes match these filters`. A failure preserves the rows and shows **Retry search**. Edits schedule a debounced request even when the UI is otherwise idle. If a query is edited and then restored before its reply lands, it is sent again.

![Paste picker searching all fields for "deploy", with a body excerpt and Copy, Copy Fenced, and Delete on each result](../../assets/screenshots/paste-picker.png)

The command palette lists actions. The picker lists pastes, with Copy, Copy Fenced, and Delete on each row. Click a result or press `Enter` to open it. All fields and Body results include an excerpt for a literal body match. A pending query displays `Searching...`. A failure offers Retry, and requests resume on Retry or a query or scope change. Editing the query or scope discards old results. Reopening retains and selects the query text and reruns it. Fresh rows after these transitions select the first hit and scroll to the top.

Editor input typed while the previous draft saves or the selected body loads is replayed when it opens. This includes the delete chord, which edits the text. A pointer press, `Escape`, another app shortcut, or a failed load drops the queued input. A picker result, new paste, or restored startup paste outside the sidebar results stays selected through background refreshes until selection, query, collection, or language filter changes.

Picker copies leave the active draft and selection intact. The latest copy wins, including a successful copy from another UI surface. A copy with no selected text leaves the pending picker copy alone.

Deleting another paste keeps the current draft and restores the originating input. Deleting the open paste keeps the picker in charge of keyboard input until the delete and replacement load settle, and blocks dismissal and unrelated selection changes. A queued selection takes priority over the adjacent fallback. Failure releases the block and keeps the picker. After success, `Escape` returns to the originating input.

### Find

**Find** searches the open body, selects a match, and scrolls it into view. Its label and count sit inside the query field. Switching pastes keeps the query and selects its first match. Opening a sidebar or picker All fields or Body hit primes Find with the originating query when it matches the body. This also works when the picker reopens the active draft. Metadata-only hits leave the existing Find query alone.

Growing the query refines the current match from its start. Prev, Next, Case, `Enter`, and `Shift+Enter` keep keyboard focus in the query. Closing with `Escape` or **Close** returns focus to the editor and preserves the selected match and query. Find and picker excerpts share the backend's case policy. Insensitive ASCII queries fold ASCII only. Other insensitive queries lowercase whole strings, mapping matches back to whole source characters even when a character expands, such as `İ`.

### Discovery overlays and help

The palette offers Duplicate once the selected paste body has loaded. It copies the current editor draft, including unsaved edits.

![The command palette and the F1 shortcut help, shown side by side](../../assets/screenshots/command-palette-and-help.png)

The palette, picker, and help are mutually exclusive. Their query owns the keyboard. `Escape` or the toggle shortcut returns focus to the originating input if it still exists. Input batched around transitions keeps arrival order. `Enter` applies the preceding query before routing later input, and commands that open another workflow keep that workflow's focus.

Closing the window waits for retained discovery or paste input to reach its destination, then flushes pending saves. A Cut must reach the clipboard before the app saves its deletion. If the input still waits after the shutdown timeout, the app cancels closing and retains the input. When exit bypasses this drain, the app leaves an unreplayed batch with a Cut unapplied.

While discovery is open, background New, Paste into Editor, Save, Delete, sidebar focus, and Properties shortcuts are blocked, including delayed **Paste as new paste** replies. Commands chosen in the palette remain available. [Diff and History](#diff-and-history-workflows) have separate controls.

Palette, picker, and Diff queries fill their row. [Palette rows](ui-palette.md) show the action and a shortcut or description. Search matches either. Keyboard and query changes keep the selected command visible.

Dispatch, palette hints, and help share a shortcut registry. Help includes app actions and selected navigation, editing, and Find bindings. It omits plain arrows, standard select/copy/cut/undo/redo keys, and palette search terms. Help spells chords per platform, grouping aliases in the row for the primary binding. Search matches descriptions and chords, omits empty sections, and scrolls to the first result on edits. Each open starts at App actions. Clear keeps query focus. Opening Help over History or Diff temporarily hides that window and preserves its state.

**Backup database** and **Open backup location** are available with or without a paste selected. Save edits and let any save, restore, or backup finish before requesting a backup. [A successful backup](../deployment.md#backups) reports its path in the status bar. **Open backup location** creates the destination if needed and opens it in the desktop file manager.

### Status and notifications

Routine confirmations and progress, such as `Copied paste content.` or `Saving current paste before switching...`, appear only in the status bar. Failures, warnings, and refused actions also raise a toast and show in the status bar's attention color. A deletion always raises a toast: it offers Undo when the paste was staged for [delete undo](../storage.md#what-survives-what), and otherwise reads `Paste deleted. Undo unavailable.` Toasts stack bottom-right just above the status bar, newest nearest it, so they never cover the top bar or the editor toolbar. They paint above the Diff and History windows, even after a click brings one forward, so a refusal or Undo stays visible and clickable, and below open popups, menus, and tooltips. In code, `set_status` is status-bar only and `notify`/`notify_with_action` add the toast ([`state_feedback.rs`](../../crates/localpaste_gui/src/app/state_feedback.rs)).

### Startup and styling

The GUI installs its [dark palette and font](ui-palette.md) independent of the system theme. Editor geometry uses the resolved font if the named Editor style is missing.

Floating windows use [`ModalWindowExt::show_modal`](../../crates/localpaste_gui/src/app/ui/mod.rs). They keep their close button where supported and cannot collapse.

Startup reopens the paste that was open when the app last closed, along with the smart and language filters. If that paste no longer exists, for example after `lpaste delete` while the app was closed, the selection clears without a deletion message. A paste deleted while open still reports it.

GUI state belongs to the database it was saved with: the open paste and filters above, plus eframe's window size and position and egui memory such as zoom, floating-window positions, and scroll offsets. The default store keeps it in eframe's per-user file (macOS `~/Library/Application Support/LocalPaste.rs/app.ron`, Linux `~/.local/share/io.github.pszemraj.localpaste/app.ron` or under `XDG_DATA_HOME`, Windows `%APPDATA%\LocalPaste.rs\data\app.ron`). Any other `DB_PATH` keeps it in `DB_PATH/gui-state.ron`, so a second store, a dev build, or a probe run never reads or overwrites the default store's GUI state. A `DB_PATH` that resolves to the default store, including a symlink to the [active platform default](../storage.md#choosing-a-database), counts as the default ([`is_default_db_path`](../../crates/localpaste_core/src/config/default_store.rs)).

## Diff and history workflows

With a paste selected, open **Diff** or **History** in the toolbar. In the command palette, search for `diff` to find **Compare with another paste**, or `history` to find **Version history**. Press Escape to close the window.

### History

**Current working copy** previews the editor, including unsaved edits. Stored versions show age, size and language, such as `3 min ago | 705 B | rust`. After a week the row shows the date. Hover for local save time or select a row for the full timestamp, size and preview.

- **Restore this version** asks for confirmation and displays the [retention limit](../storage.md#version-history-storage). Pending title and tag edits apply with the restore. The selected paste stays read-only until the operation finishes. Closing the app waits for the result. A failure leaves the draft open.
- **Duplicate as New Paste** copies the snapshot into a separate paste.
- History pauses autosave through confirmation. Explicit Save and closing the app still save the draft. Closing History resumes autosave.

### Diff

![Diff window comparing the open paste against another paste, with removed lines in red and added lines in green](../../assets/screenshots/diff.png)

Each time Diff opens, it focuses the comparison query. The request survives egui's sizing pass and the release of the toolbar click so accessibility focus refers to a visible node. After that, the user controls focus.

The left side includes unsaved edits from `active_snapshot`. Loading another paste for comparison leaves the current selection and edit locks alone. Diff keeps autosave running. The backend compares frozen text snapshots and the UI renders the cached result.

[Diff row tints](ui-palette.md) extend across gaps. Each line stays on one row, with an ellipsis for overflow. Layout stops at `MAX_RENDER_CHARS_PER_LINE`. When the combined input exceeds `MAX_DIFF_INPUT_BYTES` or the diff exceeds `MAX_INLINE_DIFF_LINES`, the preview shows the sizes and limit instead of rows.

### Window behavior

Diff and History close the palette and picker and prevent either from reopening. They block switching, automatic reselection and shortcuts that would create, edit or delete a paste. A refused switch keeps pending input. The reason appears beside the paste ID, on disabled sidebar controls and in the status bar after a blocked action. Only a matching failure clears a pending restore or snapshot load.

Diff prefers 1180 by 760 points and History 1080 by 760. Both stay 12 points inside the viewport and shrink with it. Lists and previews scroll within the available space. Changing a comparison or loading a version leaves the window geometry stable. Dragging an edge resizes the panes, and each window reopens where it closed.

## Language and highlighting checks

Run this checklist when touching detection/highlight/filter code.

1. Start the GUI with Magika enabled using `cargo run -p localpaste_gui --bin localpaste-gui`.
2. Create a paste for each example in Auto mode. Replace each `\n` with a line break and check the language chip.

   | Expected chip | Paste content |
   | --- | --- |
   | `rust` | `fn main() {\n    let greeting = "hello from LocalPaste";\n    println!("{greeting}");\n}` |
   | `python` | `import os\nimport sys\nprint('working directory:', os.getcwd(), 'arguments:', sys.argv)` |
   | `shell` | `#!/bin/bash\nset -e\necho "Building the LocalPaste release package"\ncargo build --release` |
   | `json` | `{\n  "name": "localpaste",\n  "description": "Local-first paste manager"\n}` |
   | `auto` | `fn main() { println!("hi"); }` |

   The short example stays below the [detection minimum](../language-detection.md#detection-flow) even when split into three lines. A long single line also stays `auto`. Replace the short example with the complete Rust snippet and expect `rust`.

3. Open Properties drawer, set language to `Plain text`, save, and verify chip reads `plain` (not `auto`).
4. With that same paste still manual plain, edit content into the Rust example above and verify language remains `plain`.
5. Switch language back to `Auto`, save, and verify the language chip shows unresolved auto state.
6. Make a content edit and verify auto-detection resolves and locks to `rust`.
7. Validate alias interoperability in UI filtering:
   - Set active language filter to `cs`. Verify both `csharp` and `cs` pastes remain visible.
   - Set active language filter to `shell`. Verify `bash`/`sh` labeled content matches.
8. Validate syntax resolver behavior against the matrix in [language-detection.md#gui-highlight-resolution](../language-detection.md#gui-highlight-resolution):
   - alias labels should resolve to non-plain grammars where expected,
   - unsupported labels should remain metadata-visible while rendering plain text.
   - In Markdown, put a Rust fence after a `- ` list marker, add an indented body, then an unindented `ordinary prose` line. The final line returns to prose colors. Repeat with an ordered marker, tildes, and a following sibling list item.
   - In Markdown, type ```` > > ```rust ````, `> > let x = 1;`, ```` > > ``` ```` and `> > after`, then an unquoted `plain line`. The fence body and both fence lines use the code color, while `after` and `plain line` return to prose colors. Repeat with `~~~` and with a single `> ` prefix.
   - In Markdown, paste lines indented with real tab characters (the editor's `Tab` key inserts spaces), as Obsidian and Logseq write nested lists: `- outer item`, `<tab>- inner item with words`, `<tab>continued text here`, `- second outer`, then `1. ordered` and `<tab>continued ordered text`. Every tab-indented line keeps prose colors, with the list-marker color on its `-` if it has one, rather than the code color of an indented block. After ordinary prose and a blank line, a `<tab>`-indented line is still code.
9. Validate large-buffer guardrail:
   - Verify the [plain-rendering threshold](../language-detection.md#virtual-editor-async-highlight-flow) using a large paste with a concrete language label.
10. Re-run keyboard/navigation sanity checks listed in [Keyboard And Navigation Contract](#keyboard-and-navigation-contract) after language UI edits.
11. Repeat with heuristic detection using the [build option](../language-detection.md#feature-topology).

## Manual GUI checklist

Use the [build commands](devlog.md#build-and-run) and [disposable fixture dataset](gui-perf-protocol.md#runbook) for changes to GUI interaction or state. Check that startup shows the embedded API endpoint and All contains the named fixtures. Run the [keyboard contract](#keyboard-and-navigation-contract) with a visible caret and confirm that Save clears the dirty state.

### Search and discovery

- Search for an item low in the sidebar, select it, and clear the query. Check that the selection remains in view. Repeat after opening a Code paste in the picker and switching to All. Scroll away, then wait for a refresh or switch apps and back. The manual scroll position should hold.
- Test [sidebar spacing](#sidebar-and-filters) with bursts of edits in current and older date groups. Hover and click in a gap, then cross it with `Up` or `Down`. Search for those pastes and check that the gaps disappear.
- Use title-only, metadata-only, and body-only fixtures in both searches. Combine a smart collection and language filter. Compare prose with embedded fences and standalone technical fences against the [filter semantics](../language-detection.md#filter-and-search-semantics).
- Open a different paste from an empty picker query and confirm that its first line is visible. Search for body text near the end of a long paste, check the excerpt, then open it and check the selected match. Repeat from the sidebar. With Find on match two, switch to a matching paste and confirm it starts at match one. Check Next and Prev wrap, Case narrows matching, and typing after closing Find replaces the selected match.
- Copy, Copy Fenced, and delete a disposable picker result while another paste has an unsaved edit. Check the clipboard, row removal, and retained draft.
- Check that only the picker returns paste rows for a body query. With a dirty editor, open each discovery surface and press `Ctrl/Cmd+Shift+V`. Its query receives the clipboard and the draft stays intact. The palette's **Paste as new paste** still creates a paste.
- In Help, search by description and a native chord such as `Cmd+Shift+K` on macOS or `Ctrl+Shift+K` elsewhere. An unmatched query should keep the window size, and Clear should restore all shortcuts. Verify focus return to the editor selection and sidebar query with `Escape`, `F1`, and Close. Open Help over History and Diff and check that dismissal restores their active snapshot or comparison.
- Set `AUTO_SAVE_INTERVAL=60000` for the test GUI. Leave an unsaved edit open and search for `bodyneedle` in sidebar and picker Body scopes. [From a second terminal](../cli-gui-workflows.md#connect-to-the-running-gui), update a different paste through `PUT /api/paste/:id` with JSON `{"content":"bodyneedle"}`, then delete it via `DELETE /api/paste/:id`. Check that both searches add and remove the hit without returning focus to LocalPaste, and the draft stays open. An update to the locked paste should return HTTP 423 without refreshing either query.
- With many [large fixture pastes](gui-perf-protocol.md#runbook), type and replace a body query several times, then switch pastes while a search is running. The selection should load promptly and late results should match the latest query for each surface. Type an extra character and immediately erase it before the replacement search starts. Results for the original query should still arrive.

### Editing and paste

- Edit the title using `Enter` and blur. Edit the name, tags, and language in Properties, save, and verify the list projection.
- Paste a 20-30 line block near the bottom of the visible editor. Check that the inserted tail and caret appear.
- In Markdown, select `phrase` and paste `https://example.com/docs`. Check `[phrase](https://example.com/docs)`, Undo with selection restored, Redo, and persistence after restart. Repeat with non-URL text, a plain paste, an empty selection, and the URL destination selected. Compare with the [Markdown paste behavior](#editor).
- Run the [native paste probes](#navigation-probe) for app switching, F1 dismissal, rapid repeats, and persisted records. Also leave a sidebar filter active and Find open on `foo`. Create a paste from `foo bar` and immediately paste `!`. The editor should contain `foo bar!` even if the filter hides it.
- Check [shifted paste routing](#keyboard-and-navigation-contract) from the title, sidebar search, focused editor, and no open paste. Click another paste and issue the chord before it loads. Verify that the append belongs to the new selection.
- Start **Paste as new paste**, open Help, dismiss it, then paste fresh text. Verify that a delayed clipboard reply from the canceled action cannot overwrite the fresh paste.

### Selection, line breaks, and wrapping

- Double-click a word and triple-click a line. On a line longer than 10,000 characters, check that `End` reaches its real end and double-click works beyond column 10,000. Drag across lines and check the selected range, autoscroll direction, and behavior once the document edge is reached.
- Load `a\rb\n# c\n` with actual line separators. Delete `b`, undo, redo, then type `x`. The body should be `ax\r\n# c\n`. Check that Left, Right, and shifted selection cross the CRLF pair with a visible caret.
- Load the Rust text `// comment\u2028let b = 2;\u2029let c = 3;` with actual Unicode separators. Both `let` lines should retain Rust colors. `Ctrl/Cmd+Home`, `End`, `Shift+Home`, and Copy should copy only `// comment`. Replace several rows while keeping a middle row unchanged and making the last replaced row a comment. Check its color through Undo and Redo.
- Wrap at about four columns. In `abcd\nab\n`, press `Down` from the end of `abcd` and check that the caret is at the end of `ab`. In `wxyz\nabcdefgh\n`, press `Up` twice from the end of `abcdefgh` and check that the caret reaches the end of `wxyz`.
- Narrow the viewport to one wrap column with `🦀` or `你好`. Check that the first row is visible and hit testing maps to the glyph.

### History, locks, and restart

- Open History and Diff from their palette queries. Compare unsaved content in Diff and switch comparison targets. Navigate History with Older and Newer, duplicate a snapshot, and verify the new paste. Reopen both windows and check their [geometry and focus](#diff-and-history-workflows).
- With Documents active, open a Code paste from the picker, then open History or Diff. Resize or move the window to expose a sidebar row, click that row, and dismiss the version window. The Code paste should still be open.
- Save body A, replace it with C and save again, then type D and open History before autosave. Leave History open past the autosave delay. Confirm that **Current working copy** previews D and the API still reads C. Choose A, cancel **Restore this version** once, then confirm it. Check the restored text and language. Restart on the same `DB_PATH` and verify that D, C, and A appear in History with a retention limit of at least three.
- Try **Backup database** with a dirty editor and confirm that the action asks you to save. Save, create the backup, and compare the reported path with the folder opened by **Open backup location**. Open the [restored copy](../deployment.md#backups) in a separate test database and check the paste and its history.
- While the GUI [holds the selected paste's lock](locking-model.md#gui-ownership), verify that an external mutation receives the [lock error](locking-model.md#error-surface-contract).
- Run the [language and highlighting checks](#language-and-highlighting-checks).
