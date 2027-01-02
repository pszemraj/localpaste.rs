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

For Rust changes, run the following checks from the repository root.

```bash
# 1) compile all targets
cargo check --workspace --all-targets --all-features

# 2) format
cargo fmt --all

# 3) lint
cargo clippy --workspace --all-targets --all-features

# 4) LoC policy check
cargo run -p localpaste_tools --bin check-loc -- --max-lines 1000 --warn-lines 900

# 5) audit duplicate code and unused symbols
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

Use Python 3.11, PyYAML and `yamllint` to match the workflow's lint job. Bash is required to validate workflows with Bash run blocks. Pass a workflow file or a directory containing workflows. For changes to the navigation runners or contract, run the [probe self-test](gui-notes.md#navigation-probe).

## Server and CLI smoke test

Build the two debug binaries from the repository root. In a fresh shell, run the Bash or PowerShell example to check that a body search returns the created paste, verify the saved content after restart and confirm that the deletion survives another restart. Both use a separate database and an OS-assigned port.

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
expect_output() {
  local expected="$1" actual
  shift
  actual=$("$cli" "$@") || exit 1
  if [[ "$actual" != "$expected" ]]; then
    printf 'Unexpected output from lpaste %s: %s\n' "$*" "$actual" >&2
    exit 1
  fi
}
trap 'if [[ -n ${pid:-} ]]; then stop_server; fi' EXIT
printf 'Smoke test directory: %s\n' "$DB_PATH"

start_server
printf 'smoke hello' | "$cli" new --name smoke-test
id=$("$cli" list --limit 1 | awk '{print $1}')
hits=$("$cli" search hello | awk '{print $1}')
if [[ -z "$id" || "$hits" != "$id" ]]; then
  echo 'Search did not return the created paste' >&2
  exit 1
fi
expect_output "smoke hello" get "$id"
stop_server

start_server
expect_output "smoke hello" get "$id"
"$cli" delete "$id" --yes
expect_output '[]' --json list
stop_server

start_server
expect_output '[]' --json list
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

foreach ($pass in 1, 2, 3) {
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
        if ($pass -lt 3 -and (Invoke-Paste get $id | Out-String).Trim() -ne "smoke hello") { throw "Content mismatch" }
        if ($pass -eq 2) { Invoke-Paste delete $id --yes }
        if ($pass -ge 2 -and (Invoke-Paste --json list | Out-String).Trim() -ne "[]") { throw "Expected empty list" }
    } finally {
        if (!$proc.HasExited) { $proc.Kill() }
        $proc.WaitForExit()
    }
}
```

The database and logs remain under `target/` for inspection.

## Tooling CLI contracts

Both [source checks](#validation-loop) require an existing directory of Rust source for `--root`.

### `generate-test-data`

Write paste and folder fixtures to a disposable directory with `--db-path` or [`DB_PATH`](../config_reference.env). Both options protect the [current and former platform stores](../storage.md#choosing-a-database) unless you pass `--allow-default-db`. Clearing requires both `--clear` and `--yes`.

### `check-loc`

Both thresholds must be positive and `--warn-lines` cannot exceed `--max-lines`. Policy violations, malformed exception registries and stale exception paths produce a nonzero exit status.

### `check-ast-dupes`

The default scan covers production bodies. Use `--include-tests` to compare test bodies too. Test-only helpers stay out of dead-symbol and visibility findings.

The scanner resolves module declarations before standalone roots, so `cfg(test)` propagates through out-of-line modules, `mod.rs` and `#[path]` in any file order. Binaries in `src/bin/*.rs` resolve child modules beside the entrypoint. A file reachable from production stays in scope. The scanner treats `tests/` as relative to `--root` and checks unresolved files conservatively without Cargo target metadata.

The scanner counts callback paths in recognized attributes such as Clap's `value_parser` and Serde's `deserialize_with`, including attributes inside `cfg_attr`. The scanner does not expand procedural macros.

- Set both thresholds in `[0.0, 1.0]`, with `--near-miss-threshold` at most `--threshold`. Use positive values for `--k` and `--min-nodes`.
- Parse errors fail the run even in excluded test files. `--allow-parse-errors` permits partial results if the scan still finds function bodies.
- `--fail-on-findings` fails on duplicates, near misses, likely dead code or candidates for narrower visibility.
