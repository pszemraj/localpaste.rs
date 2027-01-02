# GUI Notes

## Runtime flags

Set [GUI environment variables](../config_reference.env) before launching the app. To check [egui inspection](https://github.com/emilk/egui/blob/0.36.2/crates/egui_inspection/README.md), [start a disposable GUI](devlog.md#build-and-run) with `EGUI_INSPECTION=1`. In `egui-mcp`, use `ui_attach` and find **+ New Paste** with `ui_widget_tree`. Click it with `ui_click`, send synthetic text with `ui_type_text` and check the editor with `ui_screenshot`. Verify the saved body [through the CLI](../cli-gui-workflows.md#connect-to-the-running-gui). Restart with the variable unset and check that the app has no inspection listener.

See the [performance runbook](gui-perf-protocol.md#runbook) for trace setup. Set `LOCALPASTE_NAV_PROBE_PYTHON` to select the Python executable for the [probe runners](#navigation-probe).

## Keyboard and navigation contract

| Shortcut | Action |
| --- | --- |
| `Ctrl/Cmd+N` | New paste. Holding the chord creates only one. |
| `Ctrl/Cmd+S` | Save content and metadata. |
| `Ctrl/Cmd+F` | Reopen the sidebar and focus search. Drag the resize edge or double-click it to collapse the sidebar, and drag from the left edge to reopen it. |
| `Ctrl/Cmd+K` or `Ctrl/Cmd+Shift+P` | Toggle the command palette. |
| `Ctrl/Cmd+Shift+K` | Toggle the paste picker. |
| `Ctrl/Cmd+I` | Toggle Properties. |
| `F1` | Toggle searchable shortcut help. |

Outside text fields and popups, request deletion of the selected paste with `Ctrl+Delete` on Windows and Linux or `Cmd+Backspace` or `Cmd+Delete` on macOS. The sidebar, editor, and palette **Delete** actions request the same confirmation. Confirm **Delete paste** in the status bar or press `Escape` to cancel. Holding the chord never confirms it. In the editor, `Ctrl+Delete` and `Ctrl+Backspace` delete the next and previous word on Windows and Linux. On macOS, `Cmd+Backspace` deletes to the start of the line.

[Windows treats](https://github.com/emilk/egui/blob/0.36.2/crates/egui-winit/src/lib.rs) `Shift+Delete`, including `Ctrl+Shift+Delete`, as Cut, which requires a selection. On Linux, `Ctrl+Shift+Delete` still deletes the next word.

In the focused editor, `Ctrl/Cmd+A/C/X/Z/Y` select all, copy, cut, undo, and redo. `Ctrl/Cmd+Shift+Z` also redoes. Undoing a deletion, cut, or selection replacement restores the text and its original selection direction. Undo keeps up to 500 steps and 8 MiB of inserted and removed text. The latest edit is always kept, even if it displaces all earlier steps. Typing starts a new step at line breaks and after 256 bytes. Switching pastes retains up to eight recent histories within a 32 MiB budget including saved bodies. Reopening a changed body drops its old Undo history.

### Clipboard shortcuts

- `Ctrl/Cmd+V` pastes into the focused editor or text field. Without a focused text input, it creates a paste and puts the caret after the text. Whitespace-only text raises a toast and creates nothing.
- `Ctrl/Cmd+Shift+V` pastes at the caret in the focused editor. Outside the editor, including the title and sidebar search, it appends on a new last line of the paste being opened, or the current paste if no switch is pending. A refresh keeps that destination. If the paste is gone, the append is canceled. With no open or pending paste, it uses the first visible sidebar row. If no row is visible, it creates a paste. The palette, picker, and help route the text to their own queries.

When New or Paste creates a paste or Shift+Paste targets a body that is still loading, edits and Save wait for the previous draft to save and the target body to load. A later focus shortcut or click in sidebar search waits behind those edits. Text typed after the click goes to search. LocalPaste ignores other pointer presses during this wait because rows and toolbar actions can move. [Save](../architecture.md#gui-save-pipeline) includes only edits that precede the shortcut. Separate Cut gestures stay distinct. Find refreshes before the caret moves to the end.

egui-winit sends a Paste event without a V press. LocalPaste reads the ordered `ModifiersChanged` events and records each paste chord before deferring any input. Releasing Ctrl/Cmd or Shift in the same batch preserves the routing above. Native deactivation clears the modifier state. egui-winit normalizes clipboard CRLF to LF. Text submitted through the API or CLI keeps its original line endings.

### Recovering queued input

These steps apply to New and clipboard actions. [Opening a picker result](#search-and-paste-picker) has different cancellation rules.

- If creation fails, the original content and queued typing stay in memory. Typing after the failure still goes to the new paste until you retry or cancel. Press `Ctrl/Cmd+S` to retry in a new, empty paste. LocalPaste replays the retained input there so you can shorten an oversized body. Press `Escape` to discard the queued input.
- If an outgoing save fails or LocalPaste cannot lock or read the target of New or a queued append, continued typing stays with the target. When the target is unavailable, correction keys also stay with the queued input until you explicitly change focus. `Ctrl/Cmd+S` retries the switch, reads the latest saved body under the lock and saves the queued edits. Edits after the retry shortcut belong to the target, even in the same frame or while an earlier autosave is pending. `Escape` dismisses an open menu, palette, picker or shortcut help, closes focused Find or cancels a focused metadata edit first. Otherwise it discards input still queued for the target editor.
- To repair a failed save, click the outgoing draft, move its caret, undo or delete. Autosave keeps that draft open. While input is queued for the failed switch, LocalPaste blocks New, History, Diff, switching elsewhere and deleting either paste. Clicking sidebar search or a metadata field gives that field focus and preserves the queued edits. Find and its navigation and case controls send typing to the query. A retry from Find still saves the queued text. Closing Find returns focus to the outgoing editor.
- With focus back in the outgoing draft, `Ctrl/Cmd+S` saves the repair and resumes the switch. The target opens with the queued text ready for autosave or another explicit Save. You can also choose the same target in the picker to resume typing there.

### Focus and text navigation

Outside clicks, other inputs, discovery surfaces, and native deactivation release editor focus. Editor toolbar actions can preserve it. Deactivation applies earlier text and paste events first, keeps the selection, and ends any drag. The last native focus event in the frame decides ownership. While unfocused, `Ctrl/Cmd+C` still copies the editor selection if no other text input has focus. Returning to the window restores editor focus when the same draft is still open and no other control has taken focus.

Uncommitted IME composition replaces the selection on screen. Saves preserve the original text until composition commits. Clicking elsewhere, deactivation or focus moving to a discovery surface cancels composition and restores the original text and selection. Committing records one undoable replacement.

IME surrounding-text deletion removes characters outside the selection or active preedit, preserving its text and direction. It records one undoable edit against the original text, so canceling or committing composition afterward never restores provisional text through Undo.

- `Up`/`Down` move the sidebar selection only as bare arrows while neither the editor nor a text input owns the keyboard and no overlay, combo list, or menu is open, so arrows pressed with a language popup open never switch pastes or save its type-ahead choice. If the selected paste is not in the visible list, the first press selects the first visible row. Arrows with `Ctrl`/`Alt`/`Shift`/`Cmd` stay with editor-selection semantics.
- Command-modified `Tab` and `Enter` leave the text alone. Plain `Tab` indents each selected line that has non-whitespace content by four spaces, and inserts four spaces at a single caret. `Shift+Tab` removes one leading tab or up to four spaces from each affected line. A partial single-line selection indents the whole line, directional selections survive indentation and undo/redo, and each indentation is one undo step.
- Shift-click and Shift-drag extend the editor selection from its existing anchor using the modifiers captured at mouse press, even if Shift is released before the mouse. Clicks on floating windows, including their edges, leave the underlying caret and selection untouched.
- Up and Down preserve the caret's visual row at a wrap boundary. Moving into a column covered by a wide glyph keeps the caret on the destination row.
- Horizontal steps, Backspace and Delete respect extended grapheme clusters, including emoji sequences and combined accents. CRLF is one navigation boundary. Left/Right and shifted selection cross both characters without placing the caret between them. Edits and undo/redo keep the caret on a visible position and preserve unedited line endings.
- Over-wide glyph wrapping (emoji/CJK in very narrow viewports) consumes at least one glyph per row to avoid blank visual rows.
- A tab is drawn four spaces wide with no tab stops, and wrapping, column mapping, and vertical caret movement count it the same way, so a tab-indented line wraps inside the editor instead of running past its right edge.

## Navigation probe

The navigation probe writes per-frame NDJSON for native keyboard focus and caret checks: actual viewport and caret bounds, visible-caret status, Find focus, and scroll offset, so contracts assert visibility as well as cursor indices. The runners set the [navigation probe variables](../config_reference.env). Set them directly only for local debugging or manual Wayland checks.

- Scenario contract: [nav_contract.json](nav_contract.json)
- Assertion checker: [../../tools/nav_probe_assert.py](../../tools/nav_probe_assert.py)
- Linux X11 runner: [../../tools/nav_probe_run_linux_x11.sh](../../tools/nav_probe_run_linux_x11.sh)
- macOS runner: [../../tools/nav_probe_run_macos.sh](../../tools/nav_probe_run_macos.sh), with the `paste_*` helper [../../tools/nav_probe_paste_macos.py](../../tools/nav_probe_paste_macos.py)
- Windows runner: [../../tools/nav_probe_run_windows.ps1](../../tools/nav_probe_run_windows.ps1)

For navigation scenarios, the runners seed disposable data under `target/`, wait for a frame with virtual-editor keyboard focus, inject native chords, and record NDJSON. They stop the GUI after recording the result.

On Windows, `-GracefulShutdown` requests a normal window close. Use `--help` on Unix or `Get-Command ./tools/nav_probe_run_windows.ps1 -Syntax` on Windows for options. Use `--list` or `-List` to list selected scenarios. Windows runs write a `*.manifest.json` beside the log and `-Assert` verifies it. See the [checker options](../../tools/nav_probe_assert.py) to re-verify a saved bundle.

The Linux runner requires Bash with `mapfile` and support for `realpath -m`, including for `--list`. Navigation scenarios require an X11 session and `xdotool`. Use the same probe environment variables to check Wayland manually, where compositor policy restricts synthetic input. The runner sets `LOCALPASTE_LINUX_DESKTOP_ENTRY=off` to keep desktop integration out of probe runs. It defaults to `LIBGL_ALWAYS_SOFTWARE=1` and `WGPU_BACKEND=gl` to avoid host GPU/EGL startup noise. Set either variable beforehand to override.

```bash
tools/nav_probe_run_linux_x11.sh --build --assert --only ctrl_home_from_middle
tools/nav_probe_run_linux_x11.sh --assert --summary
```

The macOS and X11 clipboard probes check [paste routing](#clipboard-shortcuts) after a window switch with the caret inside a line and with no text input focused. For the latter, the runner focuses sidebar search and presses Escape before switching away. Both runners check native focus loss and return. The checker requires one native payload per paste chord. Each frame's `native_paste_count` counts arrivals before routing, since a queued append can consume the payload before it reaches the UI events in `raw_events`.

The opt-in Linux paste scenarios also require `xvfb-run`, `xauth`, `xclip`, and `xmessage`. Each starts a private Xvfb display with the GUI and a competing process pinned to one CPU. With an unsaved edit, the runner sends zero-delay native paste chords after switching windows or dismissing Help. It verifies Undo, Redo, and complete API records before and after reopening the disposable store. Run them with `--paste-only` or select one with `--only`.

```bash
tools/nav_probe_run_linux_x11.sh --build --paste-only --assert --summary
tools/nav_probe_run_linux_x11.sh --only paste_linux_repeat_after_switch --assert --summary
```

macOS automation requires Accessibility permission for the terminal running the script. The [Swift driver](../../tools/nav_probe_macos_driver.swift) checks for an on-screen window owned by the launched process before the runner activates it and sends native keys. This check also runs when clipboard scenarios reopen the store.

```bash
tools/nav_probe_run_macos.sh --build --assert --only cmd_up_from_middle --summary
tools/nav_probe_run_macos.sh --build --assert --summary
```

macOS `paste_*` scenarios use persisted fixtures and the `LocalPasteReview` test bundle, with a fresh temporary `DB_PATH` and the loopback endpoint published by the GUI. The helper types and pastes through native events, reads bodies and metadata through the embedded API, and checks them again after restarting the GUI.

Keep LocalPaste frontmost during the palette, picker and Help query checks. If the exact pasted text is visible but no control reports focus, the probe rechecks accessibility focus for up to two seconds.

Run clipboard scenarios with `--paste-only` or select one by name with `--only`. App switch scenarios use `Cmd+Tab` and copy synthetic text from a disposable native fixture window. The probe backs up every clipboard item and representation. If another copy replaces the fixture, the probe keeps the newer content and reports the private backup path. Avoid using the clipboard while the probe runs.

```bash
tools/nav_probe_run_macos.sh --build --paste-only --assert --summary
```

Use `--key-delay-ms 80` for a held chord or `--key-delay-ms 0` for rapid release. In paste scenarios only the paste chord uses that delay. Setup chords use an 80 ms hold. With `--capture`, the runner writes `<log stem>.capture.json` beside the log with the scenario and isolated endpoint, then waits for `<log stem>.continue`. Completed paste records contain the synthetic API readback and restart comparison. An unmet native precondition fails the assertion. The no-open scenario uses the one-shot selection setup flag to bypass normal startup selection.

Windows automation runs from Windows PowerShell 5.1 or PowerShell 7 and sends navigation chords through low-level `SendInput`. `-UseSendKeys` is a fallback for debugging the driver itself.

```powershell
tools\nav_probe_run_windows.ps1 -Build -Assert -Only ctrl_home_from_middle
tools\nav_probe_run_windows.ps1 -Build -Assert -Summary
```

Use `python tools/nav_probe_assert.py --check-spec docs/dev/nav_contract.json --windows-runner tools/nav_probe_run_windows.ps1 --self-test` to lint scenario ids, driver chord syntax, macOS key-code entries, Windows runner key support, and manifest-completeness checks without launching the GUI.

To record a full Windows Ctrl-key run, use `-CtrlOnly` without `-Only`. Set a repeat count if you need multiple runs of each scenario. Verify the saved manifest with the same minimum repeat count. This example runs each scenario twice.

```powershell
./tools/nav_probe_run_windows.ps1 -Build -Assert -CtrlOnly -RepeatCount 2 -Manifest target/nav-windows.manifest.json
python tools/nav_probe_assert.py --manifest target/nav-windows.manifest.json --require-full-windows-ctrl --min-repeat-count 2
```

### Windows installer taskbar check

The GUI sets its process AppUserModelID to `io.github.pszemraj.localpaste` before opening its first window. The MSI uses the same identifier on the LocalPaste Start menu shortcut.

1. In a clean Windows profile, install the MSI. Launch LocalPaste from Start and check that its taskbar button shows the LocalPaste icon. Pin it to the taskbar, close it, and relaunch from the pin. Check that the window opens under that pin with one LocalPaste button.
2. In a separate profile, install the previous MSI and pin LocalPaste. Close the app and install the upgrade. Launch from the existing pin without re-pinning. Check the icon and button grouping, then launch from Start and confirm that it uses the same pin. If re-pinning changes the result, record both outcomes.

## Stable behavior notes

### Sidebar and filters

![Sidebar search for "infra" showing four matching pastes, with Dockerfile selected](../../assets/screenshots/sidebar-search.png)

The sidebar groups pastes by the local date of the last update. **Today** and **Yesterday** have their own headings. **This Week** covers the remaining dates back through the same weekday last week. Older pastes appear under **Earlier**. The **This Week** filter includes Today and Yesterday as well. **Recent (30d)** uses the last 30 days measured from the time of the query. **Unfiled** shows pastes without a folder.

Search shows ranked results without date headers. Sidebar, picker, and Diff rows use full-width click targets with ellipsized titles and right-aligned language labels. The normal gap between adjacent rows is shared by those rows. Date headers and separators keep their own space.

Selection and filter changes reveal the selected row and its date header, if applicable, once the resulting rows appear. Refreshes, saves, and renames under unchanged filters preserve manual scroll. A selection excluded by the current filters can be revealed when later filters include it.

Within each date group, gaps above the median receive extra vertical space up to 12 points, scaled by `(gap - median) / (gap + median)`. The calculation uses [the displayed rows](../../crates/localpaste_gui/src/app/ui/sidebar/list.rs) and ignores their absolute age. Space stays empty and unclickable. Search results and rows next to date headers have no extra gaps.

The scope menu and language filter split the row below search. The language filter appears when any paste has a language or a filter is still active, offers **All languages**, and combines with [the smart filter](../language-detection.md#filter-and-search-semantics). At the default sidebar width, the first row of chips selects a time window, the second selects a content kind and the third offers **Unfiled**, **Short** and **Other**. The rows wrap in a narrower sidebar and fit its default width at display scales from 100% to 200%. The minimum window fits six paste rows.

Under unchanged search and filter settings the open draft and its edit lock survive a refresh, even if the row disappears or the paste opened outside the results. Undo restores the deleted paste without interrupting a selection waiting for saves or a body load. Otherwise it saves the current draft, including tags, before opening the restored paste. Selecting the active paste cancels a pending switch unless it would discard [queued input during repair](#recovering-queued-input). A repeated load reply cannot overwrite an initialized draft.

See [API refresh and polling](../architecture.md#gui-save-pipeline) for when sidebar rows and open-picker results update.

### Editor

Title, language, Apply, and up to three tag chips share the toolbar with Copy, Find, Diff, History, More, and Delete. More contains Copy Link, Duplicate, [Export](../language-detection.md#text-export-extensions), and Properties. Clicking a tag searches the sidebar. Extra tags use a `+N` chip that shows all tags on hover and opens Properties. In a narrow editor the action group moves to a second row, then each group wraps as needed. Properties is non-modal and leaves the editor available.

The Properties fields become editable when the selected paste loads. Separate tags with commas. Unquoted tags are trimmed and deduplicated ignoring ASCII case. Use JSON string quotes to preserve exact values. For example, `"New York, NY", CLI, "cli"` keeps all three tags.

The toolbar title commits on `Enter`, blur or Save. While the title or Properties Name has focus, waiting past the autosave delay leaves a half-typed name available to cancel. Body autosave still runs and includes any accepted language change. The provisional name and staged tags stay editable. A blank title keeps the saved name and leaves body and tag saves available. Leaving the blank field restores the saved name. `Escape` in the title, Properties Name, or Tags cancels changes since focus or the most recent Save in that field, including a Save waiting for an earlier write. Edits elsewhere stay dirty. See [Auto and pinned languages](../language-detection.md#detection-flow).

A click in a text field places its caret before subsequent keystrokes take effect, even when they arrive together.

In the toolbar and Properties language menus, type a label prefix to reveal and select a match. Matching ignores case and whitespace and accepts symbols such as `c#` or `c+`. Repeat a character to cycle through matches. For example, `p` cycles through Perl, Plain text and PowerShell, and `a` selects Auto.

An unmatched prefix leaves the choice alone. The prefix clears after a second of inactivity or when the menu closes. Press `Enter`, click outside or move focus to accept the choice. Press `Escape` to restore the choice at opening without saving the change.

With no paste selected, the editor says **Select a paste from the sidebar** and shows [shortcut hints](#discovery-overlays-and-help).

Typing, paste, and navigation reveal the caret. Document jumps and Find center it. A different paste starts at the first line before any match reveal. Manual scroll stays until the next edit or navigation action. Virtual rows use zero vertical spacing so hit testing tracks rendered row height.

Dragging from the editor extends the selection beyond the viewport or window and autoscrolls until a document edge. Pressing below the last line anchors at EOF. Overlay clicks and the floating scrollbar preserve the selection. The scrollbar hit strip includes its expanded hover width and outer margin.

In Markdown (including `md`), pasting one HTTP(S) URL over a single line of selected text inserts `[selection](URL)` as one undoable edit. [`format_markdown_link`](../../crates/localpaste_gui/src/app/util.rs) handles escaping and inline code. Surrounding whitespace and line breaks stay outside the brackets, including the trailing newline of a triple-clicked line.

A multiline selection, an empty selection, only whitespace or an existing URL gets a normal paste. This lets you replace the destination of a link. Other languages and non-URL clipboard text also paste normally.

### Search and paste picker

The sidebar and picker keep independent queries and scopes for the session. Sidebar search applies the active filters before returning up to 512 matches. The picker searches across collections and languages and returns up to 40 matches. Use it to open a paste without changing the sidebar filters. An open scope menu owns the arrows, `Enter`, and `Escape`. Opening discovery closes the menu. See [search fields and ranking](../language-detection.md#search-matching-and-ranking).

Sidebar scope changes keep the prior rows and reading position until results arrive. Empty results show `No matching pastes` or `No pastes match these filters`. A failure preserves the rows and shows **Retry search**. Edits schedule a debounced request even when the UI is otherwise idle. If a query is edited and then restored before its reply lands, it is sent again.

![Paste picker searching all fields for "deploy", with a body excerpt and Copy, Copy Fenced, and Delete on each result](../../assets/screenshots/paste-picker.png)

Click a picker result or press `Enter` to open it. A blank query shows up to 30 recent pastes immediately. Changing a nonblank query or its scope clears old results and shows `Searching...` while the new search runs. Reopening the picker selects and reruns a retained nonblank query. The first fresh hit is selected at the top.

A committed write reruns a nonblank query in the open picker, even after a search failure. The picker keeps existing rows visible during the refresh and follows the highlighted paste if it moves. If that paste disappears just as you press `Enter`, the picker stays open. To retry a failed search manually, choose **Retry** or change the query or scope.

When the picker starts a switch, LocalPaste queues editor input and Save until the previous draft saves and the selected body loads. The delete chord edits the text. LocalPaste discards that input if the outgoing save fails, the target edit lock is unavailable or the selected body fails to load. A pointer press, `Escape`, or a shortcut that changes focus also cancels it.

Picker copies leave the active draft and selection intact. The latest copy wins, including a successful copy from another UI surface. A copy with no selected text leaves the pending picker copy alone.

The picker **Delete** button opens confirmation for that result. Deleting the open paste makes it read-only until deletion finishes. If saving or deleting fails, the draft becomes editable again. Deleting another paste keeps the current draft and restores the originating input. Deleting the open paste keeps the picker in charge of keyboard input until the delete and replacement load settle, and blocks dismissal and unrelated selection changes. A queued selection takes priority over the adjacent fallback. Failure releases the block and keeps the picker. After success, `Escape` returns to the originating input.

### Find

**Find** selects a literal match in the open body and scrolls it into view. Its label and count sit inside the query field. Switching pastes keeps the query and reveals the first match with the caret after it, so typing leaves the match intact.

Opening an All fields or Body result from the sidebar or picker fills Find with the search query only if it matches the body literally under the current case setting. This also works when the picker reopens the active draft. Metadata hits and [body matches](../language-detection.md#search-matching-and-ranking) that rely on whitespace or accent differences leave the existing query alone.

Growing the query refines the current match from its start. Navigation follows the current caret or selection after an edit. Prev, Next, Case, `Enter`, and `Shift+Enter` keep keyboard focus in the query. Closing with `Escape` or **Close** returns focus to the editor and preserves the selected match and query.

### Discovery overlays and help

The palette offers Duplicate once the selected paste body has loaded. It copies the current editor draft, including unsaved edits.

![The command palette and the F1 shortcut help, shown side by side](../../assets/screenshots/command-palette-and-help.png)

The palette, picker, and help are mutually exclusive. Their query owns the keyboard. `Escape` or the toggle shortcut returns focus to the originating input if it still exists. Input batched around transitions keeps arrival order. `Enter` applies the preceding query before routing later input, and commands that open another workflow keep that workflow's focus.

Discovery blocks background New, Paste into Editor, Save, Delete, sidebar focus, and Properties shortcuts. It also cancels delayed **Paste as new paste** replies. Commands chosen in the palette remain available. See [Diff and History restrictions](#diff-and-history-workflows).

Palette, picker, and Diff queries fill their row. [Palette rows](ui-palette.md) show the action and a shortcut or description. Search matches either. Keyboard and query changes keep the selected command visible. If a command appears above the selection while a paste loads, `Enter` still runs the highlighted command.

Dispatch, palette hints, and help share a shortcut registry. Help includes app actions and selected navigation, editing, and Find bindings. It omits plain arrows, standard select/copy/cut/undo/redo keys, and palette search terms. Help spells chords per platform, grouping aliases in the row for the primary binding. Search matches descriptions and chords, omits empty sections, and scrolls to the first result on edits. Each open starts at App actions. Clear keeps query focus. Opening Help over History or Diff temporarily hides that window and preserves its state.

The palette also offers [database backups](../deployment.md#backups) without a selected paste.

### Status and notifications

The status bar shows **Unsaved**, **Saving...** or **Saved** for the current draft, including metadata. A failed save leaves the draft open and pauses automatic retries for that revision. Another edit starts the autosave timer again. Check the message before retrying.

- For an oversized paste, copy the text somewhere safe and shorten the body to fit [the configured byte limit](../security.md#request-size). If creation failed, follow the [New and paste retry steps](#recovering-queued-input).
- For a [storage failure](../storage.md#durability-and-atomicity), fix the reported problem, press `Ctrl/Cmd+S` and check for **Saved**. If the worker disconnects, copy unsaved text out of the editor before restarting.
- If the worker disconnects before a paste loads or the target of New or an append was deleted, use **Copy queued text** in the status bar. The copy preserves insertions in order and omits corrections and caret moves that require the target body. Closing the window requires requesting that copy first. Paste the copied text somewhere safe before closing.
- To abandon changes to an open paste after a failed save, close any overlay, click **Discard edits…** in the status bar and confirm **Discard unsaved edits**. The button stays hidden while a save or queued editor input is pending.

Routine confirmations and progress appear in the status bar. Warnings, failures, and refused actions also raise a toast and use the status bar's attention color. Deletion names the paste when available and offers [Undo](../storage.md#delete-undo-staging) when staging succeeds. Otherwise it reports `Paste deleted. Undo unavailable.`

Toasts stack above the status bar, newest nearest it. They stay above Diff and History even when one is raised, and below popups, menus, and tooltips. A warning raised while the window is hidden starts its timer when it first appears. Undo notices have their own slots and expire on schedule even while hidden. In [`state_feedback.rs`](../../crates/localpaste_gui/src/app/state_feedback.rs), `set_status` updates only the status bar. `notify` also adds a toast and accepts an optional action.

### Closing the window

On macOS, `Cmd+Q`, **Quit** and system requests to quit share the window close checks. LocalPaste waits up to two seconds for paste creation, queued input, a restore and [pending saves](../architecture.md#gui-save-pipeline). A Cut must reach the clipboard before its deletion is saved. LocalPaste sends macOS the result of those checks so a clean window can quit during logout or restart.

The window stays open if a save, load or restore fails, the wait times out, or a backup is in progress. If the window is minimized or covered, pending work cancels the close, including keyboard deletions in the title or tags. Check the [save status](#status-and-notifications) and close again.

### Startup and styling

The GUI uses its [dark palette](ui-palette.md) with [resolved editor font metrics](ui-palette.md#editor-font).

On Linux, LocalPaste can install a user icon and desktop entry for stable installations. AppImages ship their own integration. Builds run directly from Cargo's target directory skip desktop setup by default, and unmanaged entries remain in place. See [`LOCALPASTE_LINUX_DESKTOP_ENTRY`](../config_reference.env) to disable setup or opt in for a transient executable.

Floating windows use [`ModalWindowExt::show_modal`](../../crates/localpaste_gui/src/app/ui/mod.rs). They keep their close button where supported and cannot collapse.

Startup reopens the paste that was open when the app last closed, along with the smart and language filters. If that paste no longer exists, for example after `lpaste delete` while the app was closed, the selection clears without a deletion message. A paste deleted while open still reports it.

The open paste, filters, window geometry, zoom and scroll offsets belong to the selected database. On reopening, zoom scales the UI while the minimum native window size stays the same. The restored window is sized to fit the current display when its dimensions are available. A custom store uses `DB_PATH/gui-state.ron`. A [path or symlink](../../crates/localpaste_core/src/config/default_store.rs) that resolves to the [platform default](../storage.md#choosing-a-database) uses eframe's per-user file.

| Platform | GUI state for the default store |
| --- | --- |
| Linux | `$XDG_DATA_HOME/io.github.pszemraj.localpaste/app.ron` or `~/.local/share/io.github.pszemraj.localpaste/app.ron` |
| macOS | `~/Library/Application Support/LocalPaste.rs/app.ron` |
| Windows | `%APPDATA%\LocalPaste.rs\data\app.ron` |

## Diff and history workflows

With a paste selected, open **Diff** or **History** in the toolbar. In the command palette, search for `diff` to find **Compare with another paste**, or `history` to find **Version history**. Press `Escape` to close the window.

### History

![History with the newest stored snapshot selected and actions to restore it or duplicate it as a new paste](../../assets/screenshots/history.png)

**Current working copy** previews the editor, including unsaved edits. Stored versions show age, size and language, such as `3 min ago | 705 B | rust`. After a week the row shows the date. Hover for local save time or select a row for the full timestamp, size and preview.

Use **Older** and **Newer** or the down and up arrows to move between versions. For bodies larger than 256 KiB, the preview shows numbered rows with up to 10,000 characters per line. Restore and Duplicate use the full stored text. To inspect a long line in full before restoring, [fetch the snapshot with `lpaste get-version`](../cli-gui-workflows.md#compare-and-recover-versions).

- **Restore this version** opens a modal confirmation with the version identifier, local save time and retention limit. The selected paste stays read-only until the restore finishes. A failure leaves the draft open. See [restore and duplication](../storage.md#version-history-storage) for what each operation keeps.
- **Duplicate as New Paste** creates a separate copy of the stored snapshot. Close History to open the copy. Choosing Restore before closing History leaves the restored paste open instead.
- History pauses autosave through confirmation. Explicit Save and closing the app still save the draft. Closing History resumes autosave and keeps the current paste open even if it fell out of the sidebar results. Restore and duplicate act on the snapshot shown when the button is clicked, even if a navigation key arrives in the same frame.

### Diff

![Diff window comparing the open paste against another paste, with removed lines in red and added lines in green](../../assets/screenshots/diff.png)

Each time Diff opens, it focuses the comparison query. Search by title, ID, tag or stored language. Diff shows up to 40 matching candidates, excluding the open paste. To compare against a historical version, use [`lpaste diff`](../cli-gui-workflows.md#compare-and-recover-versions).

Query focus survives egui's sizing pass and release of the opening toolbar click. Subsequent navigation keeps the user's chosen focus.

The left side includes unsaved edits from `active_snapshot`. Loading another paste for comparison leaves the current selection and edit locks alone. Diff keeps autosave running. The backend compares frozen text snapshots and the UI renders the cached result.

[Diff row tints](ui-palette.md) extend across gaps. Changed rows mark CRLF, CR and missing line endings in brackets. An unmarked changed row ends with LF. Each line stays on one row, with an ellipsis for overflow. Layout stops at [10,000 characters per line](../../crates/localpaste_gui/src/app/mod.rs). The [preview](../../crates/localpaste_gui/src/app/ui/diff_modal.rs) reports the limit if the inputs exceed the [combined input limit](../architecture.md#versions-and-comparisons) or the result exceeds 20,000 rows, including context and separators.

### Window behavior

Diff and History close the palette and picker and prevent either from reopening. They block switching, automatic reselection and shortcuts that would create, edit or delete a paste. A refused switch keeps pending input. The reason appears beside the paste ID, on disabled sidebar controls and in the status bar after a blocked action. Only a matching failure clears a pending restore or snapshot load.

Diff prefers 1180 by 760 points and History 1080 by 760. Both stay 12 points inside the viewport and shrink with it. Lists and previews scroll within the available space. Changing a comparison or loading a version leaves the window geometry stable. Dragging an edge resizes the panes, and each window reopens where it closed.

## Language and highlighting checks

Run these checks after changes to detection, highlighting, or filters.

1. Start the GUI with the default Magika feature and a [disposable database](devlog.md#build-and-run).
2. Create a paste for each example in Auto mode. Replace each `\n` with a line break, save and check the [sidebar language label](../language-detection.md#detection-flow).

   | Sidebar label | Paste content |
   | --- | --- |
   | `rust` | `fn main() {\n    let greeting = "hello from LocalPaste";\n    println!("{greeting}");\n}` |
   | `python` | `import os\nimport sys\nprint('working directory:', os.getcwd(), 'arguments:', sys.argv)` |
   | `shell` | `#!/bin/bash\nset -e\necho "Building the LocalPaste release package"\ncargo build --release` |
   | `json` | `{\n  "name": "localpaste",\n  "description": "Local-first paste manager"\n}` |
   | `auto` | `fn main() { println!("hi"); }` |

   The short example stays below the [detection minimum](../language-detection.md#detection-flow) even when split into three lines. Replace the short example with the complete Rust snippet, save and expect `rust`.

3. Open Properties, set the language to **Plain text**, save, and confirm that the sidebar label reads `plain`.
4. Replace the body with the Rust example, save and check that the label stays `plain`.
5. Select **Auto**, save and check that the label resets to `auto`.
6. Edit the Rust example and save. Check for `rust`, then replace the body with the Python example and save. Check that the label changes to `python`.
7. Check language aliases in the sidebar.
   - Set active language filter to `cs`. Verify both `csharp` and `cs` pastes remain visible.
   - Set active language filter to `shell`. Verify `bash`/`sh` labeled content matches.
8. Check the [resolver's expected language mappings](../language-detection.md#gui-highlight-resolution), including unsupported labels that render as plain text. In Markdown, exercise the [list, quote, and fence cases](highlighting.md#markdown-grammar) below.
   - In Markdown, put a Rust fence after a `- ` list marker, add an indented body, then an unindented `ordinary prose` line. The final line returns to prose colors. Repeat with an ordered marker, tildes, and a following sibling list item.
   - In Markdown, use the following quoted fence. The body uses one code color and the delimiters use the theme's keyword color. The last two lines return to prose colors. Repeat with tildes and with a single quote marker.

     ~~~~markdown
     > > ```rust
     > > let x = 1;
     > > ```
     > > after
     plain line
     ~~~~
   - In Markdown, paste lines indented with real tab characters (the editor's `Tab` key inserts spaces), as Obsidian and Logseq write nested lists: `- outer item`, `<tab>- inner item with words`, `<tab>continued text here`, `- second outer`, then `1. ordered` and `<tab>continued ordered text`. Every tab-indented line keeps prose colors, with the list-marker color on its `-` if it has one, rather than the code color of an indented block. After ordinary prose and a blank line, a `<tab>`-indented line is still code.
9. Run the [large-buffer threshold check](gui-perf-protocol.md#manual-verification-checklist).
10. Re-run keyboard/navigation sanity checks listed in [keyboard and navigation contract](#keyboard-and-navigation-contract) after language UI edits.
11. Repeat with heuristic detection using the [build option](../language-detection.md#feature-topology).

## Manual GUI checklist

Start the GUI with the [disposable fixture dataset](gui-perf-protocol.md#runbook). Confirm that the status bar shows the embedded API endpoint and All lists the named fixtures. Check the [keyboard shortcuts](#keyboard-and-navigation-contract) with a visible caret and confirm that Save clears the dirty state.

### Search and discovery

- Search for an item low in the sidebar, select it, and clear the query. Check that the selection remains in view. Repeat after opening a Code paste in the picker and switching to All. Scroll away, then wait for a refresh or switch apps and back. The manual scroll position should hold.
- Test [sidebar spacing](#sidebar-and-filters) with bursts of edits in current and older date groups. Hover and click in a gap, then cross it with `Up` or `Down`. Search for those pastes and check that the gaps disappear.
- Use title-only, metadata-only, and body-only fixtures in both searches. Combine a smart collection and language filter. Compare prose with embedded fences and standalone technical fences against the [filter semantics](../language-detection.md#filter-and-search-semantics).
- Open a different paste from an empty picker query and confirm that its first line is visible. Search for body text near the end of a long paste, check the excerpt, then open it, check that Find reveals the match, and type a suffix. The matched text should stay intact. Repeat from the sidebar. With Find on match two, switch to a matching paste and confirm it starts at match one. Check Next and Prev wrap, Case narrows matching, and typing after closing Find replaces the selected match.
- Copy, Copy Fenced, and confirm deletion of a disposable picker result while another paste has an unsaved edit. Check the clipboard, row removal, and retained draft.
- Search for body text in the palette, picker and Help. Only the picker should return paste rows. With a dirty editor, open each discovery surface and press `Ctrl/Cmd+Shift+V`. Its query receives the clipboard and the draft stays intact. The palette's **Paste as new paste** still creates a paste.
- In Help, search by description and a native chord such as `Cmd+Shift+K` on macOS or `Ctrl+Shift+K` elsewhere. An unmatched query should keep the window size, and Clear should restore all shortcuts. Verify focus return to the editor selection and sidebar query with `Escape`, `F1`, and Close. Open Help over History and Diff and check that dismissal restores their active snapshot or comparison.
- Set `AUTO_SAVE_INTERVAL=60000` for the test GUI. Leave an unsaved edit open and search for `bodyneedle` in sidebar and picker Body scopes. [From a second terminal](../cli-gui-workflows.md#connect-to-the-running-gui), update a different paste through `PUT /api/paste/:id` with JSON `{"content":"bodyneedle"}`, then delete it via `DELETE /api/paste/:id`. Check that both searches add and remove the hit without returning focus to LocalPaste, and the draft stays open. An update to the locked paste should return HTTP 423 without refreshing either query.
- With many [large fixture pastes](gui-perf-protocol.md#runbook), type and replace a body query several times, then switch pastes while a search is running. The selection should load promptly and late results should match the latest query for each surface. Type an extra character and immediately erase it before the replacement search starts. Results for the original query should still arrive.

### Editing and paste

- On macOS, launch with `MAX_PASTE_SIZE=80`, enter more than 80 bytes and press `Cmd+Q`. Check that the error and draft remain visible. Shorten the draft, quit again and reopen the same store to verify the corrected text.
- Type in a new paste and immediately hide the app with `Cmd+H` or minimize the window. After the autosave delay, use [the CLI](../cli-gui-workflows.md#connect-to-the-running-gui) to verify the saved text before revealing the window.
- Edit the title using `Enter` and blur. Type a replacement or clear the title, wait past autosave, then press `Escape` to restore the last accepted name. Edit the name, tags, and language in Properties, save, and verify the list projection.
- Increase the UI zoom to 200%, close the window, and reopen the same store. Confirm the zoom persists and the window fits the display.
- Double-click **Delete** in the sidebar or editor. The status bar should ask to delete one named paste, with no changes to the store yet. Confirm **Delete paste** and verify only that paste disappears.
- Paste a 20-30 line block near the bottom of the visible editor. Check that the inserted tail and caret appear.
- In Markdown, select `phrase` and paste `https://example.com/docs`. Check `[phrase](https://example.com/docs)`, Undo with selection restored, Redo, and persistence after restart. Repeat with non-URL text, a plain paste, an empty selection, and the URL destination selected. Compare with the [Markdown paste behavior](#editor).
- Run the [native paste probes](#navigation-probe) for app switching, F1 dismissal, rapid repeats, and persisted records. Also leave a sidebar filter active and Find open on `foo`. Create a paste from `foo bar` and immediately paste `!`. The editor should contain `foo bar!` even if the filter hides it.
- Check [shifted paste routing](#clipboard-shortcuts) from the title, sidebar search, focused editor, and no open paste. Click another paste and issue the chord before it loads. Immediately type a suffix and press Save. Reopen both pastes to verify that only the newly selected body has the appended text and suffix.
- Start **Paste as new paste**, open Help, dismiss it, then paste fresh text. Verify that a delayed clipboard reply from the canceled action cannot overwrite the fresh paste.

- With a native IME, select `日本` in `a日本b`. Begin composition and wait beyond the autosave delay. Use [`lpaste get`](../cli-gui-workflows.md#search-and-retrieve-pastes) to check that the saved text still contains `日本`. Cancel and check the original selection. Repeat, commit, and verify that Undo restores the original text as one step.

### Selection, line breaks, and wrapping

- Double-click a word and triple-click a line. On a line longer than 10,000 characters, check that `Cmd+Right` on macOS or `End` on Windows and Linux reaches its real end and double-click works beyond column 10,000. Drag across lines and check the selected range, autoscroll direction, and behavior once the document edge is reached.
- Load `a\rb\n# c\n` with actual line separators. Delete `b`, undo, redo, then type `x`. The body should be `ax\r\n# c\n`. Check that Left, Right, and shifted selection cross the CRLF pair with a visible caret.
- Load the Rust text `// comment\u2028let b = 2;\u2029let c = 3;` with actual Unicode separators. Set the language to Rust and focus the editor. Both `let` lines should retain Rust colors. On macOS, press `Cmd+Up`, `Cmd+Right`, `Cmd+Shift+Left` and `Cmd+C`. On Windows and Linux, use `Ctrl+Home`, `End`, `Shift+Home` and `Ctrl+C`. The clipboard should contain only `// comment`. Replace several rows while keeping a middle row unchanged and making the last replaced row a comment. Check its color through Undo and Redo.
- Wrap at about four columns. In `abcd\nab\n`, press `Down` from the end of `abcd` and check that the caret is at the end of `ab`. In `wxyz\nabcdefgh\n`, press `Up` twice from the end of `abcdefgh` and check that the caret reaches the end of `wxyz`.
- Narrow the viewport to one wrap column with `🦀` or `你好`. Check that the first row is visible and hit testing maps to the glyph.

### History, locks, and restart

- With at least two stored snapshots, preview the newest stored snapshot. Click **Restore this version** as you press Down. The confirmation should show the snapshot you were viewing. Cancel without applying it.
- Open History and Diff from their palette queries. Compare unsaved content in Diff and switch comparison targets. Navigate History with Older and Newer, duplicate a snapshot, close History and verify the new paste. Reopen both windows and check their [geometry and focus](#diff-and-history-workflows).
- With Documents active, open a Code paste from the picker, then open History or Diff. Resize or move the window to expose a sidebar row, click that row, and dismiss the version window. The Code paste should still be open.
- With a [retention limit](../config_reference.env) of at least three, copy A and choose **Paste as new paste**. Replace A with C and save to archive A, then replace C with D and open History before autosave. Leave History open past the autosave delay. Confirm that **Current working copy** previews D and the API still reads C. Choose A, cancel **Restore this version** once, then confirm it. Check the restored text and language. Restart on the same `DB_PATH` and verify that D, C, and A appear in History.
- Try **Backup database** with a dirty editor and confirm that the action asks you to save. Save, create the backup, and compare the reported path with the folder opened by **Open backup location**. Open the [restored copy](../deployment.md#backups) in a separate test database and check the paste and its history.
