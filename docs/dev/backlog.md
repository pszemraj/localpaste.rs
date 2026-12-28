# Engineering Backlog

An empty checkbox marks planned work. `[~]` marks work in progress.

## Editor and navigation

- [ ] Split `LocalPasteApp` into domain state groups (`EditorState`, `HighlightState`, `SearchState`, `UiState`) to reduce coupling and simplify test harness construction.
- [~] Extract focused helpers from `crates/localpaste_gui/src/app/state_ops.rs` before adding more GUI workflows.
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
- [ ] Investigate worker-side highlight diffing that avoids full line-hash scans for every request (especially tiny edits), while preserving patch correctness and stale-result dropping semantics.
- [ ] Measure whether incremental metadata updates can avoid invalidating the whole list cache after writes. Preserve the [search and refresh guarantees](../architecture.md#gui-save-pipeline).
- [ ] Capture newline-burst highlight perf evidence before adopting the tighter [performance gate](gui-perf-protocol.md#scope).

## Storage and recovery

- [ ] Decide whether legacy process-list diagnostics in `Database::new` should be retained alongside owner-lock probing or retired.
- [ ] Enforce key/value identity checks for authoritative paste rows (table key must match decoded `Paste.id`) and define repair behavior for mismatches.
- [ ] Review the remaining redb row format fallbacks against the [storage compatibility policy](../storage.md#compatibility-policy) before a stable release.
- [ ] Narrow `PasteDb` mutation API so folder assignment changes cannot bypass folder-count transaction paths.
- [ ] Track folder-count decrement failures with a persistent repair marker and run opportunistic `reconcile_folder_invariants` recovery in long-lived processes.
- [ ] Add an explicit runtime reconcile entrypoint/scheduler for metadata indexes so degraded states are repaired without restart.
- [ ] Add low-cost semantic drift detection for `pastes_meta` rows (without full content deserialization in list/search hot paths), e.g. metadata hash/version marker validation at write/reconcile time.
- [ ] Migrate remaining test-only delete-undo bundle/capped coverage to the persisted staged-token restore APIs, then remove the `#[cfg(test)]` bundle helpers if they no longer protect distinct invariants.
- [ ] Add schema-repair backup retention/rotation so repeated upgrades cannot accumulate unbounded snapshots in the DB directory.
- [ ] Revisit `TransactionOps` create/delete/move wrapper consolidation with a lock-safe transaction template only if we can preserve operation-specific invariants and error semantics without reducing readability.
- [ ] Replace real `sleep(1100ms)` version-history/retention test waits with an injectable clock or deterministic snapshot timestamp hook across core and server tests.

## Language detection

- [ ] Revisit overlapping heuristic detection matrix tests in `crates/localpaste_core/src/detection/tests.rs` (`heuristic_detects_existing_language_matrix` and `heuristic_detects_fallback_languages_and_conflict_matrix`) only if coverage stays explicit.
- [ ] Revisit Markdown-vs-YAML bias for top-level `- key: value` bullet-note content (no `---` doc start, no nesting) and decide whether product UX should prefer Markdown over YAML in that narrow shape.
- [ ] Decide whether YAML alias-only markers (`*alias`) should count as distinctive YAML structure or remain rejected as ambiguous prose.

## Native checks and tooling

- [ ] Add a native cold-start visibility check to the navigation probe, because headless tests stop at the rendering boundary. Keyboard ownership is covered by the macOS, Linux X11, and Windows runners in [gui-notes.md#navigation-probe](gui-notes.md#navigation-probe).
- [ ] Check [fresh MSI installs and upgrades](gui-notes.md#windows-installer-taskbar-check), startup with a clean Windows profile, physical hold and release gestures, and intercepted F1. Synthetic chords do not cover these cases. IME and CJK checks are optional.
- [ ] Split files flagged by [`check-loc`](devlog.md#check-loc) by responsibility as each module gets new work. Keep the relevant tests with each extraction.
- [ ] Isolate `CARGO_TARGET_DIR` for concurrent local builds. The [server smoke test](devlog.md#server-and-cli-smoke-test) already uses ephemeral ports and separate stores.
- [ ] Add structured output mode (`--output json`) for `check-ast-dupes` with stable category/severity/score fields and policy-aware `--fail-on-findings` handling.
- [ ] Add local doc/help contract checks (verify key `--help` sections and command examples stay synchronized with behavior).

## Test and code audit follow-ups

- [ ] Keep the two short version handlers in `localpaste_server/src/handlers/paste.rs` separate while Restore and hard reset have distinct routes. The AST audit matches the Axum wrappers. Both already share locking and error handling in `with_version_mutation`. Revisit if more version writes are added.
- [ ] Review the navigation and discovery test pairs flagged by [`check-ast-dupes --include-tests`](devlog.md#check-ast-dupes). Share frame setup only where the cursor, event order and IME assertions in `keyboard_navigation_audit.rs` and `discovery_input_order.rs` stay explicit.
- [ ] Consolidate shared test setup only where the assertions stay clear. The AST audit pairs body and metadata matches in `app/tests/editor_find.rs`, cache updates in `app/tests/highlight_behaviors.rs`, and tabbed notes and sentence-case lists in `detection/classification_tests.rs`.
- [ ] Evaluate a shared test bootstrap utility for temporary DB + backend event receive flows across GUI/server/core tests while keeping unit-vs-integration boundaries explicit (avoid forcing production API exposure only for tests).

## Audit exceptions

The non-LF regression in `app/tests/virtual_editor_behaviors.rs` keeps edit byte offsets, rendered caret geometry, Undo/Redo, typing, and CRLF navigation/selection in one scenario so correct buffer contents cannot hide an invisible caret. Preserve these assertions when reorganizing the test module.

Command lexical helpers live in `semantic/commands.rs`, and detection calls into them so both paths classify commands the same way. `detection/tests.rs` keeps the source/prose matrices together so fallback and Magika configurations exercise the same boundaries. The AST visibility suggestion for `detection/heuristic.rs::looks_like_python_source` is a false positive because `detection/mod.rs` re-exports it for `semantic.rs`, so crate visibility is required.
