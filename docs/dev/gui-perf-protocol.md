# GUI Performance Checks

## Scope

- English-first editor workflows only.
- Use the [GUI-primary topology](../architecture.md#gui-primary-topology) with an isolated `DB_PATH`.
- Primary perf scenario: `perf-scroll-5k-lines`.
- Manual release-gate thresholds:
  - average FPS `>= 45`
  - p95 frame time `<= 25 ms`
  - no multi-second plain fallback during newline-burst editing.
- Potential tighter gate: p95 frame time `<= 16 ms` after newline-burst measurements are captured and reviewed.

## Headless Checks

The headless list and search test times command submission through the worker reply on 1,500 generated pastes. [Headless list and search test](../../crates/localpaste_gui/tests/headless_workflows.rs)

The backend scheduling tests hold a search open while loading a paste. They also check that each consumer replaces its own pending search, that closing a search surface suppresses its stale reply, and that an invalidation during a search restarts the current query. [Backend worker tests](../../crates/localpaste_gui/src/backend/worker/tests.rs)

Measure Markdown parsing with 1,000, 5,000, and 10,000 inline spans and compare timing growth across sizes.

```powershell
cargo test -p localpaste_gui --lib list_inline_span_scaling_probe -- --ignored --nocapture
```

The test reports parser time and rendered span counts. Keep the build profile fixed when comparing runs.

## Runbook

Set a disposable database path and enable the [GUI trace flags](gui-notes.md#runtime-flags).

```powershell
$env:DB_PATH = Join-Path (Get-Location) "target/lpaste-perf-$([guid]::NewGuid().ToString('N'))"
$env:PORT = "38973"
$env:LP_SERVER = "http://127.0.0.1:$env:PORT"
$env:LOCALPASTE_EDITOR_PERF_LOG = "1"
$env:LOCALPASTE_BACKEND_PERF_LOG = "1"
$env:LOCALPASTE_EDITOR_INPUT_TRACE = "1"
$env:LOCALPASTE_HIGHLIGHT_TRACE = "1"

cargo run -p localpaste_tools --bin generate-test-data -- --clear --yes --count 10000 --folders 50
cargo run -p localpaste_gui --bin localpaste-gui --release
```

While GUI is running, use the API endpoint shown in the status bar (`API: http://...`) for CLI/API compatibility checks. In another PowerShell terminal, seed the named cases used below through that endpoint:

```powershell
$env:LP_SERVER = "http://127.0.0.1:38973" # Replace with the GUI status-bar endpoint.
$fixtures = @{
    "perf-medium-python" = "print('fixture')`n" * 100
    "perf-100kb-python" = "print('fixture')`n" * 6400
    "perf-300kb-rust" = "fn sample() {}`n" * 21000
    "perf-scroll-5k-lines" = "fn sample() {}`n" * 5000
}
foreach ($fixture in $fixtures.GetEnumerator()) {
    $fixture.Value | cargo run --quiet -p localpaste_cli --bin lpaste -- new --name $fixture.Key
}
```

On macOS or Linux, the same runbook in bash or zsh, with the fixtures seeded from a second terminal once the GUI shows its endpoint:

```bash
mkdir -p target
export DB_PATH="$(mktemp -d "$PWD/target/lpaste-perf-XXXXXX")"
export PORT=38973
export LP_SERVER="http://127.0.0.1:$PORT"
export LOCALPASTE_EDITOR_PERF_LOG=1 LOCALPASTE_BACKEND_PERF_LOG=1
export LOCALPASTE_EDITOR_INPUT_TRACE=1 LOCALPASTE_HIGHLIGHT_TRACE=1

cargo run -p localpaste_tools --bin generate-test-data -- --clear --yes --count 10000 --folders 50
cargo run -p localpaste_gui --bin localpaste-gui --release

# Second terminal, with LP_SERVER set to the GUI status-bar endpoint:
seed() { yes "$2" | head -n "$3" | cargo run --quiet -p localpaste_cli --bin lpaste -- new --name "$1"; }
seed perf-medium-python "print('fixture')" 100
seed perf-100kb-python "print('fixture')" 6400
seed perf-300kb-rust "fn sample() {}" 21000
seed perf-scroll-5k-lines "fn sample() {}" 5000
```

Run the seed commands once per fresh dataset; the random generator does not create these fixed names.

For standalone server-only smoke/perf validation, use [devlog.md#runtime-smoke-test-server-cli](devlog.md#runtime-smoke-test-server-cli).

## Dataset Expectations

The 10,000 generated pastes cover several languages and content sizes with folder and tag metadata. The named fixtures keep the manual checks repeatable. Check scrolling and filtering across the entire [sidebar](gui-notes.md#sidebar-and-filters).

## Manual Verification Checklist

Run the full functional GUI checklist first: [gui-notes.md#manual-gui-human-step-checklist-comprehensive](gui-notes.md#manual-gui-human-step-checklist-comprehensive).

1. Medium paste (~1-10 KiB): typing at start/middle/end stays responsive.
2. Large paste (~10-50 KiB): highlighting stays visible while edits debounce/refresh.
3. Very large paste (~50-256 KiB): async/staged highlight stays stable; transient plain fallback during refresh is acceptable but should not stick.
4. Huge paste: verify the [plain-rendering threshold](../language-detection.md#virtual-editor-async-highlight-flow) and smooth scrolling.
5. Sustained typing: in a 5K-50K line document, hold a key for 3 seconds near the middle; no visible hitching and p95 stays within gate.
6. Long wrapped line: type near the middle of a minified JSON/log payload and verify no multi-frame stalls.
7. Idle baseline: open ~200 KiB content and verify CPU drops near idle between repaint intervals.
8. Window resize reflow: no long plain-text gaps after resize.
9. Trace sanity (when enabled): validate `virtual input`, `highlight`, and `editor/backend perf` logs using the runtime-flag behavior in [gui-notes.md#runtime-flags](gui-notes.md#runtime-flags).

[Open performance work](backlog.md)
