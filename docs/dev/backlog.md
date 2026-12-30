# Engineering Backlog

An empty checkbox marks planned work. `[~]` marks work in progress.

## Editor and navigation

- [ ] Split `LocalPasteApp` into domain state groups (`EditorState`, `HighlightState`, `SearchState`, `UiState`) to reduce coupling and simplify test harness construction.
- [~] Extract focused helpers from [the app state handlers](../../crates/localpaste_gui/src/app/state_ops.rs) before adding more GUI workflows.
- [ ] Extract the virtual input-routing/control-flow block from `LocalPasteApp::ui` into a dedicated per-frame input pipeline API.
- [ ] Break `render_virtual_editor_panel` into smaller helpers once the virtual input pipeline is separate.
- [ ] Combine `active_text_len_bytes`, `active_text_chars`, `active_revision` and `active_snapshot` only if a shared buffer interface makes the editor easier to read or measurably faster.
- [ ] Add a synthetic same-frame focus-loss + `Ctrl+Delete` regression once the per-frame input pipeline is extracted, so the paste-delete shortcut and editor word-delete ownership stay covered under simultaneous pointer/key input.
- [ ] Preserve CRLF in [clipboard pastes](gui-notes.md#keyboard-and-navigation-contract). egui-winit normalizes line endings before the app receives the text. Investigate reading the original clipboard text on paste chords as part of [native paste support (#35)](https://github.com/pszemraj/localpaste.rs/issues/35).
- [ ] Add a muted second sidebar metadata line when a derived handle exists.
- [ ] Evaluate code-editor-style smart Home behavior for the virtual editor (first non-whitespace <-> column 0) without regressing platform-native line/document key bindings.
- [ ] Decide whether sidebar recency grouping should keep the current rolling seven-day `This Week` behavior, switch to local-calendar week semantics, or rename the bucket to `Last 7 Days`.
- [ ] Decide whether the virtual editor should expose a read-only AccessKit text node with caret and selection metadata, or leave screen-reader support out of scope.
- [ ] Try VoiceOver on macOS, Narrator on Windows or Orca on Linux, starting with discovery dismissal and the Properties drawer. Headless checks verify focus nodes but cannot tell how a screen reader announces them.

## Search and highlighting

- [ ] Add local perf microbench coverage (list-from-metadata and highlight/layout paths) to catch regressions earlier than manual perf runs.
- [~] Measure highlight request sizes and debounce timing with fresh [performance traces](gui-perf-protocol.md#runbook), then reduce unnecessary payloads.
- [~] Reduce the fallback `base.lines.clone()` in the [highlight patch path](../../crates/localpaste_gui/src/app/highlight_flow.rs) for large files. Keep the current render visible until the replacement is ready.
- [ ] Measure [newline bursts](gui-perf-protocol.md#scope) before tightening the frame budget.
- [ ] Investigate worker-side highlight diffing that avoids full line-hash scans for every request (especially tiny edits), while preserving patch correctness and stale-result dropping semantics.
- [ ] Measure whether incremental metadata updates can avoid invalidating the whole list cache after writes. Preserve the [search and refresh guarantees](../architecture.md#gui-save-pipeline).

## Storage and recovery

- [ ] Decide whether legacy process-list diagnostics in `Database::new` should be retained alongside owner-lock probing or retired.
- [ ] Enforce key/value identity checks for authoritative paste rows (table key must match decoded `Paste.id`) and define repair behavior for mismatches.
- [ ] Review the remaining redb row format fallbacks against the [storage compatibility policy](../storage.md#compatibility-policy) before a stable release.
- [ ] Track folder-count drift with a persistent repair marker and run `reconcile_folder_invariants` in long-lived processes. [Count updates](../../crates/localpaste_core/src/db/transactions.rs) roll back with the paste write on error, but decrementing an already-zero count silently keeps it at zero.
- [ ] Add an explicit runtime reconcile entrypoint/scheduler for metadata indexes so degraded states are repaired without restart.
- [ ] Add low-cost semantic drift detection for `pastes_meta` rows (without full content deserialization in list/search hot paths), e.g. metadata hash/version marker validation at write/reconcile time.
- [ ] Add schema-repair backup retention/rotation so repeated upgrades cannot accumulate unbounded snapshots in the DB directory.
- [ ] Reuse validated migration staging copies and reclaim failed attempts when the original is still readable, without ever deleting the only recoverable copy. Schema repair currently requires both the staged database and a separate pre-repair snapshot.
- [ ] Avoid decoding every saved body during normal startup by tracking folder assignments in a verified index. Keep an authoritative scan for repair and upgrades.
- [ ] Verify the backup publication fallback and retention on a mounted exFAT volume on macOS. The automated test simulates an unsupported exclusive rename.
- [ ] Replace real `sleep(1100ms)` version-history/retention test waits with an injectable clock or deterministic snapshot timestamp hook across core and server tests.

## Language detection

- [ ] Revisit overlapping heuristic detection matrix tests in [detection tests](../../crates/localpaste_core/src/detection/tests.rs) (`heuristic_detects_existing_language_matrix` and `heuristic_detects_fallback_languages_and_conflict_matrix`) only if coverage stays explicit.
- [ ] Revisit Markdown-vs-YAML bias for top-level `- key: value` bullet-note content (no `---` doc start, no nesting) and decide whether product UX should prefer Markdown over YAML in that narrow shape.
- [ ] Decide whether YAML alias-only markers (`*alias`) should count as distinctive YAML structure or remain rejected as ambiguous prose.

## Native checks and tooling

- [ ] Add a native cold-start visibility check to the navigation probe, because headless tests stop at the rendering boundary. Keyboard ownership is covered by the macOS, Linux X11, and Windows runners in [the navigation probe](gui-notes.md#navigation-probe).
- [ ] Check [fresh MSI installs and upgrades](gui-notes.md#windows-installer-taskbar-check), startup with a clean Windows profile, physical hold and release gestures, and intercepted F1. Synthetic chords do not cover these cases. IME and CJK checks are optional.
- [ ] Review the assetless [v0.5.0 release](https://github.com/pszemraj/localpaste.rs/releases/tag/v0.5.0) and [its queued packaging run](https://github.com/pszemraj/localpaste.rs/actions/runs/38269439538) separately from the current draft-first release workflow.
- [ ] Audit [third-party notices](release-pipeline.md#packaging) against crate archives without separate license text and the exact redistribution terms for the Microsoft runtime DLLs and AppImage components.
- [ ] Split files flagged by [`check-loc`](devlog.md#check-loc) by responsibility as each module gets new work. Keep the relevant tests with each extraction.
- [ ] Isolate `CARGO_TARGET_DIR` for concurrent local builds.
- [ ] Add structured output mode (`--output json`) for `check-ast-dupes` with stable category/severity/score fields and policy-aware `--fail-on-findings` handling.
- [ ] Add local doc/help contract checks (verify key `--help` sections and command examples stay synchronized with behavior).

## Test and code audit follow-ups

- [ ] Review the navigation and discovery test pairs flagged by [`check-ast-dupes --include-tests`](devlog.md#check-ast-dupes). Share frame setup only where the cursor, event order and IME assertions in [`keyboard_navigation_audit.rs`](../../crates/localpaste_gui/src/app/tests/keyboard_navigation_audit.rs) and [`discovery_input_order.rs`](../../crates/localpaste_gui/src/app/tests/discovery_input_order.rs) stay explicit.
- [ ] Review remaining AST matches such as the tabbed-note and sentence-case cases in [classification tests](../../crates/localpaste_core/src/detection/classification_tests.rs). Keep different expected behavior visible in each case.
- [ ] Evaluate a shared test bootstrap utility for temporary DB + backend event receive flows across GUI/server/core tests while keeping unit-vs-integration boundaries explicit (avoid forcing production API exposure only for tests).

## Audit exceptions

The production-only visibility scan omits sibling tests. The following helpers need parent-module visibility.

- CLI [discovery tests](../../crates/localpaste_cli/src/tests.rs) use `api_url`, `matches_api_identity`, `discovered_server_from_file_with_reachability` and `default_resolution_connect_hint`.
- [Migration tests](../../crates/localpaste_core/src/config/migration.rs) use `stage_copy`, `open_staged_copy` and `retire_original` to interrupt a move at each durable boundary.
- GUI [restore tests](../../crates/localpaste_gui/src/app/tests/history_restore.rs) use `rollback_deferred_save_dispatches`, and [worker tests](../../crates/localpaste_gui/src/backend/worker/tests.rs) use `start_backup` to block publication while processing other commands.

Restore and hard reset have distinct HTTP behavior. The [handlers](../../crates/localpaste_server/src/handlers/paste.rs) share locking and error handling in `with_version_mutation`. The AST audit also matches the separate Axum wrappers.

The non-LF regression in [`virtual_editor_behaviors.rs`](../../crates/localpaste_gui/src/app/tests/virtual_editor_behaviors.rs) keeps edit byte offsets, rendered caret geometry, Undo/Redo, typing, and CRLF navigation/selection in one scenario so correct buffer contents cannot hide an invisible caret. Preserve these assertions when reorganizing the test module.

Command lexical helpers live in [`semantic/commands.rs`](../../crates/localpaste_core/src/semantic/commands.rs), and detection calls into them so both paths classify commands the same way. [`detection/tests.rs`](../../crates/localpaste_core/src/detection/tests.rs) keeps the source/prose matrices together so fallback and Magika configurations exercise the same boundaries. The AST visibility suggestion for [`looks_like_python_source`](../../crates/localpaste_core/src/detection/heuristic.rs) is a false positive because [`detection/mod.rs`](../../crates/localpaste_core/src/detection/mod.rs) re-exports it for [`semantic.rs`](../../crates/localpaste_core/src/semantic.rs), so crate visibility is required.
