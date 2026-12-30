# Using `lpaste` with the GUI

[Install `lpaste` from source](../README.md#server-and-cli) and put it on `PATH`. Run `lpaste --help` or `lpaste <command> --help` to see available options.

## Connect to the running GUI

Run `lpaste` with the same [database directory](storage.md#choosing-a-database) as the GUI. For a custom directory, set `DB_PATH` in both processes. Use an absolute path if they start in different working directories. [Discovery](architecture.md#discovery-and-trust) follows the GUI’s loopback HTTP listener across port changes. If the address now serves a different store or an older GUI without store-specific routes, `lpaste` exits with an error. Check the database directory and update the GUI if needed.

```bash
lpaste list --limit 20
lpaste search-meta fsdp2
```

For a non-loopback GUI listener or a standalone server, supply a reachable URL with the displayed port. On the same machine, replace `0.0.0.0` with `127.0.0.1` and `[::]` with `[::1]`. `--server` takes precedence over `LP_SERVER`. Either skips discovery. [`PORT` and `BIND`](config_reference.env) only configure the listener.

```bash
lpaste --server http://127.0.0.1:3055 list --limit 20
```

```powershell
$env:LP_SERVER = "http://127.0.0.1:3055"
lpaste list --limit 20
```

With no explicit server URL, `--no-discovery` connects to `http://127.0.0.1:38411`. Check which process owns that port before making changes.

```bash
lpaste --no-discovery list --limit 20
```

## Capture a file

Pass a UTF-8 file to `new` or [pipe text on stdin](../README.md#server-and-cli). Omit `--name` to generate a title. Use `--json` to read the new paste's `id` in a script.

```bash
lpaste --json new --file notes.txt --name "meeting notes"
```

`new` rejects empty input. When creation from stdin fails, the CLI prints the path to a private temporary file with the captured bytes. For an invalid UTF-8 stream, convert the file to UTF-8 first. If the server may have committed before the response failed, check the store before retrying. After recovery, remove the temporary file.

## Delete a paste

Supply `--yes` to delete a paste and its history permanently. Without `--yes`, the CLI explains the action and exits with status 2 without contacting the server.

```bash
lpaste delete "<paste-id>" --yes
```

## Search and retrieve pastes

Replace quoted `<...>` placeholders with IDs from `lpaste list` or `lpaste versions`.

Use `search-meta` for [tags, language, or derived terms](language-detection.md#filter-and-search-semantics). Use `search` to include the body.

`search` and `search-meta` print metadata rows, at most 50. They inherit the server's default case behavior, set by [`LOCALPASTE_SEARCH_CASE_SENSITIVE`](config_reference.env). Use an explicit flag to override the default.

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

List [stored snapshots](architecture.md#versions-and-comparisons) and fetch one by its version ID.

```bash
lpaste versions "<paste-id>" --limit 20
lpaste get-version "<paste-id>" "<version-id-ms>" > older-copy.txt
```

Compare two pastes or two versions of the same paste. Use `equal` with the same arguments to compare without a diff. With `--json`, read the `equal` field. A match exits with status 0. A mismatch and a failed request can both exit with status 1.

```bash
lpaste --json equal "<left-id>" "<right-id>"
lpaste diff "<left-id>" "<right-id>"
lpaste diff "<paste-id>" "<paste-id>" --left-version "<older-version-id-ms>" --right-version "<newer-version-id-ms>"
```

In plain text, `lpaste diff` uses the [GUI's line ending markers](dev/gui-notes.md#diff) on changed lines. With `--json`, each string in `unified` retains its original line ending.

### Restore or duplicate

If the target paste is open in the GUI, select another paste to release the [edit lock](dev/locking-model.md#error-surface-contract) before [restoring a snapshot in place](storage.md#version-history-storage) or applying a hard reset.

```bash
lpaste restore "<paste-id>" "<version-id-ms>"
```

To keep the current paste unchanged, [duplicate the snapshot](storage.md#version-history-storage). You can do this while the source paste is open.

```bash
lpaste duplicate-version "<paste-id>" "<version-id-ms>" --name "recovered-snapshot"
```

### Preview a hard reset

A [hard reset](storage.md#version-history-storage) discards history. You can preview it while the paste is open in the GUI. The preview leaves the paste unchanged and exits with status 2. With `--json`, read the count in `snapshots_to_remove`.

```bash
lpaste reset-hard "<paste-id>" "<version-id-ms>"
```

Release the [edit lock](dev/locking-model.md#error-surface-contract) and run the next command only if you intend to discard those versions. The count can change between preview and execution.

```bash
lpaste reset-hard "<paste-id>" "<version-id-ms>" --yes
```

## Scripted export of pastes

The scripts save `index.json` plus one `<safe-name>--<id>.json` file per paste in `localpaste-export/`, including content and metadata. `list` returns 10 rows by default. `list --all` follows every [metadata page](architecture.md#paste-routes). For a stable export, pause edits during the run. Use a [database backup](deployment.md#backups) for a consistent snapshot that includes version history.

### PowerShell 5.1/7 example

```powershell
$outDir = Join-Path (Get-Location) "localpaste-export"
$utf8Encoding = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = $utf8Encoding

New-Item -ItemType Directory -Force -Path $outDir | Out-Null

$indexJson = lpaste --json list --all | Out-String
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

mkdir -p "$out_dir"
lpaste --json list --all > "$out_dir/index.json"

python3 - "$out_dir/index.json" <<'PY' | while IFS=$'\t' read -r paste_id safe_name; do
import json
import re
import sys

with open(sys.argv[1], "r", encoding="utf-8") as fh:
    items = json.load(fh)

for item in items:
    name = str(item.get("name") or "paste")
    safe = re.sub(r"[^\w.\-]+", "-", name).strip("-") or "paste"
    short = safe.encode("utf-8")[:80].decode("utf-8", "ignore")
    print(f"{item['id']}\t{short}")
PY
  lpaste --json get "$paste_id" > "$out_dir/${safe_name}--${paste_id}.json"
done
```

For plain text files, use the [exact UTF-8 extraction command](#search-and-retrieve-pastes) in the loop and change the extension to `.txt`.
