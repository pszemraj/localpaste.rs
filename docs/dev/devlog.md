# Development Guide

[Architecture](../architecture.md#system-at-a-glance) maps each crate to its binaries and runtime role.

## Human-language support and review scope

Most current workflows use English. Preserve text integrity and existing Unicode behavior for all languages. Crashes, lost text, and regressions in supported input or search are bugs.

Treat additional normalization, matching, collation, segmentation, input-method behavior and interface translation as feature requests. Include a concrete workflow, sample text and expected result so the maintainer can assess the need. Programming languages and file formats have [separate detection rules](../language-detection.md).

## Build and run

Use a disposable directory and an OS-assigned port for local experiments. Without `DB_PATH`, source builds can migrate or repair your [default store](../storage.md#startup-repair).

If Cargo uses a custom output directory, replace `target/` in the examples with the `target_directory` from `cargo metadata --no-deps --format-version 1`.

```bash
cargo build --workspace --release
./target/release/lpaste --help

DB_PATH=$(mktemp -d) || exit 1
export DB_PATH BIND=127.0.0.1:0
./target/release/localpaste-gui

# Alternatively, run the headless server with the same disposable settings.
# ./target/release/localpaste
```

In a second terminal, [connect the CLI](../cli-gui-workflows.md#connect-to-the-running-gui) with the GUI's `DB_PATH` or set `LP_SERVER` to the URL printed by the server.

See [GUI runtime flags](gui-notes.md#runtime-flags) and [performance checks](gui-perf-protocol.md).

## Validation loop

Run this loop when touching Rust/runtime behavior.

```bash
# 1) compile all targets
cargo check --workspace --all-targets --all-features

# 2) format
cargo fmt --all

# 3) lint
cargo clippy --workspace --all-targets --all-features

# 4) LoC policy check
cargo run -p localpaste_tools --bin check-loc -- --max-lines 1000 --warn-lines 900

# 5) duplicate/dead-symbol audit (reports findings; --fail-on-findings makes them fail the run)
cargo run -p localpaste_tools --bin check-ast-dupes -- --root crates

# For broad refactors or test-suite consolidation, include tests in the audit.
cargo run -p localpaste_tools --bin check-ast-dupes -- --root crates --include-tests

# 6) tests for the affected crates, for example
cargo test -p localpaste_core --all-features

# 7) full build
cargo build --workspace --all-targets --all-features

# 8) docs contract check (rustdoc-checker is a separate tool, not part of this workspace)
rustdoc-checker crates --strict
```

For detection or feature changes, also run the [Magika and fallback checks](../language-detection.md#validation-targets).

After these checks, run the [server/CLI smoke test](#server-and-cli-smoke-test) and the [GUI checklist](gui-notes.md#manual-gui-checklist) as applicable, then commit the validated change. Resolve warnings or record a reason in the [backlog](backlog.md) or [LOC exceptions](loc-exceptions.toml).

For documentation-only changes, verify the affected commands, links and examples. When editing environment readers, update the [reference](../config_reference.env) and run `cargo test -p localpaste_tools --test config_reference` to check the key list, defaults and [example](../../.env.example).

For changes to `.github/workflows/*`, `.github/scripts/*` or `packaging/`, run the following checks locally. See [workflow triggers and packaging checks](release-pipeline.md#workflows) for CI coverage.

```bash
# release helper regression tests
python -m unittest discover -s .github/scripts -p 'test_*.py'

# workflow YAML + shell/release invariant validation
python .github/scripts/validate_workflow.py .github/workflows
```

Use Python 3.11, PyYAML and `yamllint` to match the workflow's lint job. Bash is required to validate workflows with Bash run blocks. Pass a workflow file or a directory containing workflows.

## Server and CLI smoke test

Build the two debug binaries from the repository root. In a fresh shell, run the Bash or PowerShell example to check that a body search returns the created paste, verify the saved content after restart and confirm deletion. Both use a separate database and an OS-assigned port.

```bash
cargo build -p localpaste_server --bin localpaste
cargo build -p localpaste_cli --bin lpaste
```

### Bash

```bash
(
set -euo pipefail
DB_PATH=$(mktemp -d "$PWD/target/lpaste-smoke-XXXXXX")
export DB_PATH BIND=127.0.0.1:0 RUST_LOG=info AUTO_BACKUP=false
cli=./target/debug/lpaste

start_server() {
  : > "$DB_PATH/server.log"
  ./target/debug/localpaste >> "$DB_PATH/server.log" 2>&1 &
  pid=$!
  for attempt in {1..100}; do
    kill -0 "$pid" 2>/dev/null || break
    LP_SERVER=$(awk '/LocalPaste running at/ {print $NF; exit}' "$DB_PATH/server.log")
    if [[ -n "$LP_SERVER" ]]; then
      export LP_SERVER
      "$cli" list --limit 1
      return
    fi
    sleep 0.1
  done
  cat "$DB_PATH/server.log" >&2
  return 1
}
stop_server() {
  kill "$pid"
  wait "$pid"
  unset pid
}
trap 'if [[ -n ${pid:-} ]]; then kill "$pid" 2>/dev/null || true; fi' EXIT

start_server
printf 'smoke hello' | "$cli" new --name smoke-test
id=$("$cli" list --limit 1 | awk '{print $1}')
[[ -n "$id" ]]
[[ $("$cli" search hello | awk '{print $1}') == "$id" ]]
[[ $("$cli" get "$id") == "smoke hello" ]]
stop_server

start_server
[[ $("$cli" get "$id") == "smoke hello" ]]
"$cli" delete "$id" --yes
[[ $("$cli" --json list) == '[]' ]]
stop_server
)
```

### PowerShell

```powershell
$env:DB_PATH = Join-Path (Get-Location) "target/lpaste-smoke-$([guid]::NewGuid())"
New-Item -ItemType Directory -Path $env:DB_PATH | Out-Null
$env:BIND = "127.0.0.1:0"
$env:RUST_LOG = "info"
$env:AUTO_BACKUP = "false"

function Invoke-Paste {
    .\target\debug\lpaste.exe @args
    if ($LASTEXITCODE -ne 0) { throw "lpaste failed" }
}

foreach ($pass in 1, 2) {
    $log = Join-Path $env:DB_PATH "server-$pass.log"
    $proc = Start-Process .\target\debug\localpaste.exe -PassThru -NoNewWindow -RedirectStandardOutput $log
    try {
        $url = $null
        for ($i = 0; $i -lt 100 -and !$proc.HasExited; $i++) {
            Start-Sleep -Milliseconds 100
            if ((Get-Content -Raw $log) -match 'LocalPaste running at (http://127\.0\.0\.1:\d+)') {
                $url = $Matches[1]
                break
            }
        }
        if (!$url -or $proc.HasExited) { throw "Server failed to start. Check $log" }
        $env:LP_SERVER = $url
        if ($pass -eq 1) {
            "smoke hello" | .\target\debug\lpaste.exe new --name smoke-test
            if ($LASTEXITCODE -ne 0) { throw "Create failed" }
            $rows = Invoke-Paste --json list --limit 1 | Out-String | ConvertFrom-Json
            $id = @($rows)[0].id
            $hits = Invoke-Paste --json search hello | Out-String | ConvertFrom-Json
            if (!$id -or @($hits).Count -ne 1 -or @($hits)[0].id -ne $id) { throw "Search did not return the created paste" }
        }
        if ((Invoke-Paste get $id | Out-String).Trim() -ne "smoke hello") { throw "Content mismatch" }
        if ($pass -eq 2) {
            Invoke-Paste delete $id --yes
            if ((Invoke-Paste --json list | Out-String).Trim() -ne "[]") { throw "Expected empty list" }
        }
    } finally {
        if (!$proc.HasExited) { $proc.Kill() }
        $proc.WaitForExit()
    }
}
```

The database and logs remain under `target/` for inspection.

## Tooling CLI contracts

### `generate-test-data`

Write paste and folder fixtures to a disposable directory with `--db-path` or [`DB_PATH`](../config_reference.env). Both options protect the [current and former platform stores](../storage.md#choosing-a-database) unless you pass `--allow-default-db`. Clearing requires both `--clear` and `--yes`.

### `check-loc`

Both thresholds must be positive and `--warn-lines` cannot exceed `--max-lines`. `--root` must name an existing directory containing Rust source. Policy violations, malformed exception registries and stale exception paths produce a nonzero exit status.

### `check-ast-dupes`

- Audit scope
  - the default scan covers production bodies. `--include-tests` also compares test bodies
  - test context follows enclosing `cfg(test)` modules, including out-of-line modules and `#[path]` declarations
  - module links are discovered before standalone roots, independent of source-file ordering. Declared `mod.rs` files inherit context, and `src/bin/*.rs` entrypoints resolve child modules beside the entrypoint
  - files shared by test and production declarations remain in the production audit. Disconnected or unresolved files are audited conservatively without Cargo target metadata
  - test-only helpers are excluded from dead-symbol and visibility findings
  - `tests/` path segments are relative to `--root`. An ancestor directory named `tests` does not hide production files
  - recognized callback paths in attribute arguments (for example, Clap `value_parser` and Serde callback values) count as usage. The audit does not expand procedural macros
- Set both thresholds in `[0.0, 1.0]`, with `--near-miss-threshold` at most `--threshold`. Use positive values for `--k` and `--min-nodes` and an existing directory for `--root`.
- Parse errors fail the run even in excluded test files. `--allow-parse-errors` permits partial results if the scan still finds function bodies.
- `--fail-on-findings` fails on duplicates, near misses, likely dead code or candidates for narrower visibility.
