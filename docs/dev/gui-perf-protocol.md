# GUI Performance Checks

## Scope

Use the [GUI-primary topology](../architecture.md#gui-primary-topology) with an isolated `DB_PATH` for English-language editing.

Scroll through `perf-scroll-5k-lines`. In the `local perf snapshot` log, look for `avg_fps` of at least 45 and `p95_ms` of at most 25 while scrolling. The GUI logs at most once every two seconds using the last 240 intervals between UI passes. Those intervals include sizing passes and idle gaps, so compare samples from sustained scrolling. Highlighting should recover without staying in plain text for several seconds after a burst of newlines. Measure those bursts before considering a tighter p95 limit of 16 ms.

## Headless checks

The [headless list and search test](../../crates/localpaste_gui/tests/headless_workflows.rs) times command submission through the worker reply on 1,500 generated pastes.

The [backend scheduling tests](../../crates/localpaste_gui/src/backend/worker/tests.rs) exercise [query cancellation and refresh](../architecture.md#gui-save-pipeline) and check that a paste can load during a search.

Measure Markdown parsing with 1,000, 5,000, and 10,000 inline spans and compare timing growth across sizes.

```bash
cargo test -p localpaste_gui --lib list_inline_span_scaling_probe -- --ignored --nocapture
```

The test reports input bytes, styled segment count and elapsed time for parsing and building the segments. Keep the build profile fixed when comparing runs.

## Runbook

Use synthetic input only. The commands enable [editor input tracing](../config_reference.env), which can write paste contents to the log. Check the log before sharing it.

From the repository root, run the first block to start the GUI and the second in another terminal to seed fixtures. For launches without visible console output, set [`LOCALPASTE_LOG_FILE`](../config_reference.env) in the first terminal. If you already set `RUST_LOG`, include `localpaste_gui=info`. When prompted, enter only the URL from the test GUI's status bar.

### PowerShell

```powershell
& {
    $ErrorActionPreference = 'Stop'
    $env:DB_PATH = Join-Path (Get-Location) "target/lpaste-perf-$([guid]::NewGuid().ToString('N'))"
    $env:BIND = "127.0.0.1:0"
    $env:LOCALPASTE_EDITOR_PERF_LOG = "1"
    $env:LOCALPASTE_BACKEND_PERF_LOG = "1"
    $env:LOCALPASTE_EDITOR_INPUT_TRACE = "1"
    $env:LOCALPASTE_HIGHLIGHT_TRACE = "1"

    cargo run -p localpaste_tools --bin generate-test-data -- --count 10000 --folders 50
    if ($LASTEXITCODE -ne 0) { throw "Failed to generate the test dataset" }
    cargo run -p localpaste_gui --bin localpaste-gui --release
}
```

```powershell
& {
    $endpoint = Read-Host "GUI API endpoint (http://...)"
    if ($endpoint -notmatch '^http://127[.]0[.]0[.]1:[0-9]+$') { throw "Expected the test GUI URL" }
    $fixtures = @{
        "perf-medium-python" = "print('fixture')`n" * 100
        "perf-32kb-python" = "print('fixture')`n" * 1920
        "perf-100kb-python" = "print('fixture')`n" * 6400
        "perf-200kb-python" = "print('fixture')`n" * 12000
        "perf-300kb-rust" = "fn sample() {}`n" * 21000
        "perf-scroll-5k-lines" = "fn sample() {}`n" * 5000
    }
    foreach ($fixture in $fixtures.GetEnumerator()) {
        $fixture.Value | cargo run --quiet -p localpaste_cli --bin lpaste -- --server $endpoint new --name $fixture.Key
        if ($LASTEXITCODE -ne 0) { throw "Failed to create $($fixture.Key)" }
    }
}
```

### Bash or Zsh

```bash
(
set -e
mkdir -p target
DB_PATH=$(mktemp -d "$PWD/target/lpaste-perf-XXXXXX")
export DB_PATH BIND=127.0.0.1:0
export LOCALPASTE_EDITOR_PERF_LOG=1 LOCALPASTE_BACKEND_PERF_LOG=1
export LOCALPASTE_EDITOR_INPUT_TRACE=1 LOCALPASTE_HIGHLIGHT_TRACE=1

cargo run -p localpaste_tools --bin generate-test-data -- --count 10000 --folders 50
cargo run -p localpaste_gui --bin localpaste-gui --release
)
```

```bash
(
set -eo pipefail
printf 'GUI API endpoint (http://...): '
read -r LP_SERVER
if [[ ! "$LP_SERVER" =~ ^http://127[.]0[.]0[.]1:[0-9]+$ ]]; then
  printf 'Expected the test GUI URL\n' >&2
  exit 1
fi
export LP_SERVER
seed() {
  awk -v line="$2" -v count="$3" 'BEGIN { for (i = 0; i < count; i++) print line }' |
    cargo run --quiet -p localpaste_cli --bin lpaste -- new --name "$1"
}
seed perf-medium-python "print('fixture')" 100
seed perf-32kb-python "print('fixture')" 1920
seed perf-100kb-python "print('fixture')" 6400
seed perf-200kb-python "print('fixture')" 12000
seed perf-300kb-rust "fn sample() {}" 21000
seed perf-scroll-5k-lines "fn sample() {}" 5000
)
```

Seed each fresh dataset once. The generated pastes exercise [sidebar](gui-notes.md#sidebar-and-filters) scrolling and filtering across languages, sizes, folders and tags. The named fixtures give repeatable editing workloads. Before measuring highlighting, select Python for the Python fixtures and Rust for the Rust fixtures. Repeated lines alone may not identify the language.

## Manual verification checklist

Start with the [disposable fixtures](#runbook).

1. Type at the start, middle and end of `perf-medium-python`. Each edit should appear promptly.
2. Edit `perf-32kb-python` and check that highlighting stays visible while edits accumulate.
3. Edit `perf-100kb-python` and confirm that highlighting stays visible or returns after a brief fallback.
4. Check the [plain-text threshold](../language-detection.md#plain-text-threshold) and smooth scrolling with `perf-300kb-rust`.
5. In a paste with 5,000 to 50,000 lines such as `perf-scroll-5k-lines`, hold a key for three seconds near the middle. Watch for visible pauses and compare p95 with the threshold.
6. Type near the middle of a long wrapped line such as minified JSON. Check for stalls spanning several frames.
7. Open `perf-200kb-python`. CPU use should drop near idle between repaints.
8. Resize the window. Check for long gaps in highlighting.
9. Check the virtual input, highlighting, and performance logs.

[Open performance work](backlog.md)
