# Using `lpaste` with the GUI

[Install `lpaste` from source](../README.md#server-and-cli) and put it on `PATH`. Run `lpaste --help` or `lpaste <command> --help` to see available options.

## Connect to the running GUI

With the GUI open, run `lpaste` in a shell using the same [database directory](storage.md#choosing-a-database). For a custom directory, set `DB_PATH` in both processes. The CLI uses the GUI's [.api-addr discovery file](architecture.md#discovery-and-trust) to find the running API, including a fallback port.

```bash
lpaste list --limit 20
lpaste search-meta fsdp2
```

Use `--server` or `LP_SERVER` to connect to a specific endpoint and skip discovery.

```bash
lpaste --server http://127.0.0.1:38411 list --limit 20
```

```powershell
$env:LP_SERVER = "http://127.0.0.1:38411"
lpaste list --limit 20
```

With `--no-discovery`, the CLI uses the explicit endpoint or the default `http://127.0.0.1:38411`. It skips the file and probe.

```bash
lpaste --no-discovery list --limit 20
```

## Search and retrieve pastes

Replace quoted `<...>` placeholders with IDs from `lpaste list` or `lpaste versions`.

Use `search-meta` for [tags, language, or derived terms](language-detection.md#filter-and-search-semantics). Use `search` to include the body.

`search` and `search-meta` print metadata rows, at most 50. They inherit the server's default case behavior, set by [`LOCALPASTE_SEARCH_CASE_SENSITIVE`](security.md#environment-variables). Use an explicit flag to override the default.

```bash
lpaste search --case-sensitive Needle
lpaste search-meta --case-insensitive needle
```

Both `get` and `get-version` print an extra newline after the content. For an exact copy in a Bash script, extract the JSON string and write its UTF-8 bytes.

```bash
lpaste get "<paste-id>" > readable.txt
lpaste --json get "<paste-id>" | python3 -c 'import json, sys; sys.stdout.buffer.write(json.load(sys.stdin)["content"].encode())' > exact.txt
```

When a reader closes the pipe early, as in `lpaste get "<paste-id>" | head`, `lpaste` stops quietly with exit status 0.

## Compare and recover versions

List a paste's snapshots and fetch one by its version ID.

```bash
lpaste versions "<paste-id>" --limit 20
lpaste get-version "<paste-id>" "<version-id-ms>" > older-copy.txt
```

Compare two pastes or two versions of the same paste. Use `equal` with the same arguments to [compare without a diff](architecture.md#read-and-write-paths). It exits with status 0 only when the contents match.

```bash
lpaste diff "<left-id>" "<right-id>"
lpaste diff "<paste-id>" "<paste-id>" --left-version "<older-version-id-ms>" --right-version "<newer-version-id-ms>"
```

### Restore or duplicate

To [restore a snapshot in place](storage.md#version-history-storage), first select a different paste in the GUI to release the [edit lock](dev/locking-model.md#paste-edit-lock-semantics).

```bash
lpaste restore "<paste-id>" "<version-id-ms>"
```

To keep working on the current paste and open a separate copy, duplicate the snapshot.

```bash
lpaste duplicate-version "<paste-id>" "<version-id-ms>" --name "recovered-snapshot"
```

API clients can send `POST /api/paste/:id/versions/:version_id_ms/restore` with no body. For a copy, send `POST` to the same path ending in `/duplicate` instead of `/restore`. The duplicate accepts an optional JSON body such as `{"name":"recovered-snapshot"}`. Both return the resulting paste.

### Preview a hard reset

A [hard reset](storage.md#version-history-storage) discards history. Preview it before deciding whether to proceed. The preview leaves the paste unchanged and exits with status 2. With `--json`, read the count in `snapshots_to_remove`.

```bash
lpaste reset-hard "<paste-id>" "<version-id-ms>"
```

Only run the next command if you intend to discard those versions. The count can change between preview and execution.

```bash
lpaste reset-hard "<paste-id>" "<version-id-ms>" --yes
```

For the API, use `GET /api/paste/:id/versions/:version_id_ms/reset-hard` to preview and `POST` on that path to apply the reset.

## Scripted export of recent pastes

The scripts save `index.json` plus one `<safe-name>--<id>.json` file per paste in `localpaste-export/`, including content and metadata. `list` returns 10 rows by default. The API caps it at 100 and has no pagination. Use a [database backup](deployment.md#backups) for a larger store or for version history.

### PowerShell 5.1/7 example

```powershell
$outDir = Join-Path (Get-Location) "localpaste-export"
$limit = 100
$utf8Encoding = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = $utf8Encoding

New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$indexJson = lpaste --json list --limit $limit | Out-String
if ($LASTEXITCODE -ne 0) { throw "Could not list pastes" }
[IO.File]::WriteAllText((Join-Path $outDir "index.json"), $indexJson, $utf8Encoding)
$items = $indexJson | ConvertFrom-Json

foreach ($item in $items) {
    $id = [string]$item.id
    $name = [string]$item.name
    $safeName = ($name -replace '[^\w\.-]+', '-').Trim('-')
    if ([string]::IsNullOrWhiteSpace($safeName)) {
        $safeName = "paste"
    }

    $fileName = "{0}--{1}.json" -f $safeName.Substring(0, [Math]::Min($safeName.Length, 80)), $id
    $payload = lpaste --json get $id | Out-String
    if ($LASTEXITCODE -ne 0) { throw "Could not fetch $id" }
    [IO.File]::WriteAllText((Join-Path $outDir $fileName), $payload, $utf8Encoding)
}
```

The explicit encoding preserves native CLI Unicode output and writes UTF-8 without a BOM on both PowerShell versions. `index.json` remains an array for empty and single-paste stores.

### Bash example

This version uses `python3` only for JSON parsing and filename sanitization.

```bash
set -euo pipefail

out_dir="$PWD/localpaste-export"
limit=100

mkdir -p "$out_dir"
lpaste --json list --limit "$limit" > "$out_dir/index.json"

python3 - "$out_dir/index.json" <<'PY' | while IFS=$'\t' read -r paste_id safe_name; do
import json
import re
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    items = json.load(fh)

for item in items:
    name = str(item.get("name") or "paste")
    safe = re.sub(r"[^\w.\-]+", "-", name).strip("-") or "paste"
    print(f"{item['id']}\t{safe[:80]}")
PY
  lpaste --json get "$paste_id" > "$out_dir/${safe_name}--${paste_id}.json"
done
```

To export plain content instead of full JSON payloads, replace `lpaste --json get ...` with `lpaste get ...` and change the output extension.
