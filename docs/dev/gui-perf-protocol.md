# GUI Performance Checks

## Scope

Use the [GUI-primary topology](../architecture.md#gui-primary-topology) with an isolated `DB_PATH` for English-language editing.

On `perf-scroll-5k-lines`, require at least 45 FPS on average and a p95 frame time of 25 ms or less. Highlighting should not fall back to plain text for multiple seconds when inserting many newlines. Measure these bursts before considering a tighter p95 limit of 16 ms.

## Headless checks

The [headless list and search test](../../crates/localpaste_gui/tests/headless_workflows.rs) times command submission through the worker reply on 1,500 generated pastes.

The [backend scheduling tests](../../crates/localpaste_gui/src/backend/worker/tests.rs) hold a search open while loading a paste. They also check that each consumer replaces its own pending search, that closing a search surface suppresses its stale reply, and that an invalidation during a search restarts the current query.

Measure Markdown parsing with 1,000, 5,000, and 10,000 inline spans and compare timing growth across sizes.

```powershell
cargo test -p localpaste_gui --lib list_inline_span_scaling_probe -- --ignored --nocapture
```

The test reports parser time and rendered span counts. Keep the build profile fixed when comparing runs.

## Runbook

Start the GUI on a disposable database with the [trace flags](gui-notes.md#runtime-flags) enabled. Binding to port zero lets the OS pick a free port.

### PowerShell

```powershell
$env:DB_PATH = Join-Path (Get-Location) "target/lpaste-perf-$([guid]::NewGuid().ToString('N'))"
$env:BIND = "127.0.0.1:0"
$env:LOCALPASTE_EDITOR_PERF_LOG = "1"
$env:LOCALPASTE_BACKEND_PERF_LOG = "1"
$env:LOCALPASTE_EDITOR_INPUT_TRACE = "1"
$env:LOCALPASTE_HIGHLIGHT_TRACE = "1"

cargo run -p localpaste_tools --bin generate-test-data -- --clear --yes --count 10000 --folders 50
cargo run -p localpaste_gui --bin localpaste-gui --release
```

From a second PowerShell terminal in the repository root, enter the endpoint shown in the GUI status bar, omitting the `API:` label.

```powershell
$env:LP_SERVER = Read-Host "GUI API endpoint (http://...)"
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

### Bash or Zsh

```bash
mkdir -p target
export DB_PATH="$(mktemp -d "$PWD/target/lpaste-perf-XXXXXX")"
export BIND=127.0.0.1:0
export LOCALPASTE_EDITOR_PERF_LOG=1 LOCALPASTE_BACKEND_PERF_LOG=1
export LOCALPASTE_EDITOR_INPUT_TRACE=1 LOCALPASTE_HIGHLIGHT_TRACE=1

cargo run -p localpaste_tools --bin generate-test-data -- --clear --yes --count 10000 --folders 50
cargo run -p localpaste_gui --bin localpaste-gui --release
```

From a second terminal in the repository root, enter the GUI status-bar endpoint and seed the named fixtures.

```bash
printf 'GUI API endpoint (http://...): '
read -r LP_SERVER
export LP_SERVER
seed() {
  awk -v line="$2" -v count="$3" 'BEGIN { for (i = 0; i < count; i++) print line }' |
    cargo run --quiet -p localpaste_cli --bin lpaste -- new --name "$1"
}
seed perf-medium-python "print('fixture')" 100
seed perf-100kb-python "print('fixture')" 6400
seed perf-300kb-rust "fn sample() {}" 21000
seed perf-scroll-5k-lines "fn sample() {}" 5000
```

Run the seed commands once per fresh dataset. The random generator does not create these fixed names.

For the standalone server, run the [restart and persistence test](devlog.md#server-and-cli-smoke-test).

## Dataset expectations

The 10,000 generated pastes cover several languages and content sizes with folder and tag metadata. The named fixtures keep the manual checks repeatable. Check scrolling and filtering across the entire [sidebar](gui-notes.md#sidebar-and-filters).

## Manual verification checklist

Run the [functional GUI checklist](gui-notes.md#manual-gui-checklist) first.

1. In a 1 to 10 KiB paste, type at the start, middle and end. Each edit should appear promptly.
2. In a 10 to 50 KiB paste, check that highlighting stays visible while edits accumulate.
3. In a 50 to 256 KiB paste, confirm that highlighting returns after any brief plain-text fallback.
4. Check the [plain-text threshold](../language-detection.md#virtual-editor-async-highlight-flow) and smooth scrolling with `perf-300kb-rust`.
5. In a document with 5,000 to 50,000 lines, hold a key for three seconds near the middle. Watch for visible pauses and compare p95 with the threshold.
6. Type near the middle of a long wrapped line such as minified JSON. Check for stalls spanning several frames.
7. Open a paste of about 200 KiB. CPU use should drop near idle between repaints.
8. Resize the window. Check for long gaps in highlighting.
9. When tracing is enabled, check the virtual input, highlighting and performance logs against the [runtime flags](gui-notes.md#runtime-flags).

[Open performance work](backlog.md)
