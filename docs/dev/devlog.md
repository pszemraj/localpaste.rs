# Development Guide

[Architecture](../architecture.md#system-at-a-glance) maps each crate to its binaries and runtime role.

## Human-language support and review scope

Most current workflows use English. Preserve text integrity and existing Unicode behavior for all languages. Crashes, lost text, and regressions in supported input or search are bugs.

Treat additional normalization, matching, collation, segmentation, input-method behavior and interface translation as feature requests. Include a concrete workflow, sample text and expected result so the maintainer can assess the need. Programming languages and file formats have [separate detection rules](../language-detection.md).

## Build And Run

```bash
# Build all workspace binaries.
cargo build --workspace --release

# GUI
cargo run -p localpaste_gui --bin localpaste-gui

# Server
cargo run -p localpaste_server --bin localpaste --release

# CLI (built binary)
./target/release/lpaste --help
```

A build started without `DB_PATH` opens the default store, the same one an installed LocalPaste uses, and a pre-stable build may run [startup repair](../storage.md#startup-repair) on it. For experiments, export a temporary `DB_PATH`, an unused `PORT`, and a matching `LP_SERVER` as the [smoke test](#runtime-smoke-test-server-cli) does.

See [server and CLI installation](../../README.md#server-and-cli), [GUI runtime flags](gui-notes.md#runtime-flags), and [performance checks](gui-perf-protocol.md).

## Validation Loop

Run this loop when touching Rust/runtime behavior.

```bash
# 1) format
cargo fmt --all

# 2) lint
cargo clippy --workspace --all-targets --all-features

# 3) full compile check
cargo check --workspace --all-targets --all-features

# 4) LoC policy check
cargo run -p localpaste_tools --bin check-loc -- --max-lines 1000 --warn-lines 900

# 5) duplicate/dead-symbol audit (reports findings; --fail-on-findings makes them fail the run)
cargo run -p localpaste_tools --bin check-ast-dupes -- --root crates

# For broad refactors or test-suite consolidation, include tests in the audit.
cargo run -p localpaste_tools --bin check-ast-dupes -- --root crates --include-tests

# 6) targeted tests for touched areas
# cargo test -p <crate> --all-features   (localpaste_core runs its Magika tests only with the magika feature, which is off by default)

# 7) full build
cargo build --workspace --all-targets --all-features

# 8) docs contract check (rustdoc-checker is a separate tool, not part of this workspace)
rustdoc-checker crates --strict
```

After these checks, run the [server/CLI smoke test](#runtime-smoke-test-server-cli) and the [GUI checklist](gui-notes.md#manual-gui-human-step-checklist-comprehensive) as applicable, then commit the validated change. Resolve warnings or record a reason in the [backlog](backlog.md) or [LOC exceptions](loc-exceptions.toml).

Documentation-only changes need checks for the content changed, not the full Rust loop.

For changes to `.github/workflows/*` or `.github/scripts/*`, run these checks locally; [Workflows](release-pipeline.md#workflows) lists when CI runs them. They do not exercise `packaging/`, so rehearse packaging changes with a manual `release-gui` run, which packages and checks all three platforms without publishing.

```bash
# release helper regression tests
python -m unittest discover -s .github/scripts -p 'test_*.py'

# workflow YAML + shell/release invariant validation
python .github/scripts/validate_workflow.py .github/workflows
```

The workflow validator needs PyYAML, `yamllint` on `PATH`, and a working Bash for shell syntax checks.

## Runtime Smoke Test (Server CLI)

Use either shell to check the API and confirm that a saved paste survives a server restart.

### Bash

```bash
export PORT=3055
mkdir -p target
export DB_PATH="$(mktemp -d "$PWD/target/lpaste-smoke-XXXXXX")"
export LP_SERVER="http://127.0.0.1:$PORT"

cargo build -p localpaste_server --bin localpaste
cargo build -p localpaste_cli --bin lpaste

# Wait until the server answers; fail if it exits first.
wait_ready() { until ./target/debug/lpaste list --limit 1 >/dev/null 2>&1; do kill -0 "$SERVER_PID" || return 1; sleep 0.2; done; }

./target/debug/localpaste &
SERVER_PID=$!
wait_ready

echo "smoke hello" | ./target/debug/lpaste new --name "smoke-test"
ID="$(./target/debug/lpaste list --limit 1 | awk '{print $1}')"
./target/debug/lpaste get "$ID"
./target/debug/lpaste search smoke

# Restart persistence check
kill "$SERVER_PID"
wait "$SERVER_PID" || true
./target/debug/localpaste &
SERVER_PID=$!
wait_ready
./target/debug/lpaste get "$ID"
./target/debug/lpaste delete "$ID"
if ./target/debug/lpaste get "$ID" >/dev/null 2>&1; then echo "deleted paste still exists" >&2; fi
./target/debug/lpaste list --limit 10

kill "$SERVER_PID"
```

### PowerShell

```powershell
$env:PORT = "3055"
$env:DB_PATH = Join-Path (Get-Location) "target/lpaste-smoke-$([guid]::NewGuid().ToString('N'))"
$env:LP_SERVER = "http://127.0.0.1:$env:PORT"

cargo build -p localpaste_server --bin localpaste
cargo build -p localpaste_cli --bin lpaste

$proc = Start-Process -FilePath .\target\debug\localpaste.exe -WindowStyle Hidden -PassThru
do { Start-Sleep -Milliseconds 200; .\target\debug\lpaste.exe list --limit 1 *> $null } until ($LASTEXITCODE -eq 0 -or $proc.HasExited)

"smoke hello" | .\target\debug\lpaste.exe new --name "smoke-test"
$id = (.\target\debug\lpaste.exe list --limit 1) -split ' ' | Select-Object -First 1
.\target\debug\lpaste.exe get $id
.\target\debug\lpaste.exe search smoke

# Restart persistence check
Stop-Process -Id $proc.Id
$proc = Start-Process -FilePath .\target\debug\localpaste.exe -WindowStyle Hidden -PassThru
do { Start-Sleep -Milliseconds 200; .\target\debug\lpaste.exe list --limit 1 *> $null } until ($LASTEXITCODE -eq 0 -or $proc.HasExited)
.\target\debug\lpaste.exe get $id
.\target\debug\lpaste.exe delete $id
.\target\debug\lpaste.exe get $id; if ($LASTEXITCODE -eq 0) { throw "deleted paste still exists" }
.\target\debug\lpaste.exe list --limit 10

Stop-Process -Id $proc.Id
```

The isolated test database remains under `target/` for inspection. The final list must exclude the deleted paste. Use an unused `PORT` if 3055 is occupied. The binary paths assume Cargo's default `target/` directory; if a Cargo config redirects it, use `target_directory` from `cargo metadata --no-deps --format-version 1`.

## Tooling CLI Contracts

### `generate-test-data`

Use a disposable store. This tool writes paste and folder data. Choose a directory with `--db-path` or `DB_PATH`. A blank `DB_PATH` is invalid. Without either setting the tool requires `--allow-default-db` to use the default. An explicit path can still name your real store. Clearing requires both `--clear` and `--yes`.

### `check-loc`

Both thresholds must be positive and `--warn-lines` cannot exceed `--max-lines`. `--root` must name an existing directory. Policy violations, malformed exception registries and stale exception paths produce a nonzero exit status.

### `check-ast-dupes`

- Audit scope:
  - default scans production bodies; `--include-tests` also compares test bodies
  - test context follows enclosing `cfg(test)` modules, including out-of-line modules and `#[path]` declarations
  - module links are discovered before standalone roots, independent of source-file ordering; declared `mod.rs` files inherit context, and `src/bin/*.rs` entrypoints resolve child modules beside the entrypoint
  - files shared by test and production declarations remain in the production audit; disconnected or unresolved files are audited conservatively without Cargo target metadata
  - test-only helpers are excluded from dead-symbol and visibility findings
  - `tests/` path segments are relative to `--root`; an ancestor directory named `tests` does not hide production files
  - recognized callback paths in attribute arguments (for example, Clap `value_parser` and Serde callback values) count as usage; the audit does not expand procedural macros
- Set both thresholds in `[0.0, 1.0]`, with `--near-miss-threshold` at most `--threshold`. Use positive values for `--k` and `--min-nodes` and an existing directory for `--root`.
- Parse errors fail the run even in excluded test files. `--allow-parse-errors` permits partial results.
- `--fail-on-findings` fails on duplicates, near misses, likely dead code or candidates for narrower visibility.
