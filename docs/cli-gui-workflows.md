# Using `lpaste` with the GUI

[Install `lpaste` from source](../README.md#server-and-cli) and put it on `PATH`. Run `lpaste --help` or `lpaste <command> --help` to see available options.

## Connect to the running GUI

Run `lpaste` with the same [database directory](storage.md#choosing-a-database) as the GUI. For a custom directory, set `DB_PATH` in both processes. Use an absolute path if they start in different working directories. [Discovery](architecture.md#discovery-and-trust) follows the GUI’s loopback HTTP listener across port changes. Clear any previous server override first with `unset LP_SERVER` in Bash or Zsh, or `$env:LP_SERVER = $null` in PowerShell.

```bash
lpaste list --limit 20
lpaste search-meta fsdp2
```

If `lpaste` reports **No verified LocalPaste GUI endpoint**, check the database path and API address in the GUI status bar. Discovery stops if the address is missing, serves another store or belongs to an older GUI without store-specific routes. Update the GUI and CLI together. To see how the client chose a connection, run `lpaste --timing list --limit 1`. Diagnostics go to stderr, so you can also use `--json` for the results. The request timeout defaults to 30 seconds. Use `--timeout` with a positive number of seconds to change it.

For a non-loopback GUI listener or a standalone server, supply a reachable URL with the displayed port. On the same machine, replace `0.0.0.0` with `127.0.0.1` and `[::]` with `[::1]`. `--server` takes precedence over `LP_SERVER`. Either skips discovery, so check the destination before writing even if you set `DB_PATH`. [`PORT` and `BIND`](config_reference.env) only configure the listener.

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

## Shell completions

Run `lpaste completions` with `bash`, `elvish`, `fish`, `powershell` or `zsh` to print a completion script. This works without a running GUI or server. For example, in a directory where you can create `lpaste.bash`, load completions for the current Bash session.

```bash
lpaste completions bash > lpaste.bash && source ./lpaste.bash
```

## Capture a file

Pass a UTF-8 file to `new` or [pipe text on stdin](../README.md#server-and-cli). Use a title of up to 1,024 UTF-8 bytes or omit `--name` to generate one. Use `--json` to read the new paste's `id` in a script.

```bash
lpaste --json new --file notes.txt --name "meeting notes"
```

`new` rejects empty input. For piped input, the CLI attempts to write a private recovery file as it reads each chunk. A full or unavailable temporary directory still allows submission. If submission fails and the temporary copy could not be kept, the CLI tries to save a private copy in your home directory. On Unix this includes a temporary file removed or replaced during submission. Use `lpaste new --recovery-dir "<writable-directory>"` to keep both the initial copy and any retry in an existing directory of your choice, including one on another volume. The CLI removes temporary copies after confirmed creation.

On failure, look for `Captured stdin kept at` in the error output. If no file could be kept, the diagnostic tells you to save the input at its source or use another recovery directory. For an invalid UTF-8 stream, convert the file to UTF-8 first.

If the server may have committed before the response failed, check `lpaste list` before retrying. To resubmit, use the printed path with `lpaste new --file "<recovery-path>"`. Verify the saved paste, then remove the temporary file.

## Delete a paste

Supply `--yes` to delete a paste and its history permanently. Without `--yes`, the CLI explains the action and exits with status 2 without contacting the server. If deletion returns `423 Locked`, [release the edit lock](dev/locking-model.md#error-surface-contract) by selecting another paste in the GUI or wait for the pending write to finish.

```bash
lpaste delete "<paste-id>" --yes
```

## Search and retrieve pastes

Replace quoted `<...>` placeholders with IDs from `lpaste list` or `lpaste versions`. The list starts with the most recently updated paste. Use `--limit` for 0 to 100 rows (default 10) or `--all` to follow every page. The two options are mutually exclusive. Plain text lists IDs and titles. Use `--json` to include fields such as `tags`, `language`, `content_len` in bytes and [`derived` metadata](language-detection.md#filter-and-search-semantics).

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

List [stored snapshots](architecture.md#versions-and-comparisons) and fetch one by its version ID. The first column of `versions` is the ID. A new paste can have an empty history until a saved edit replaces its first nonempty body. The current saved body is available through `get`. To see unsaved edits, use the GUI’s [working copy preview](dev/gui-notes.md#history).

```bash
lpaste versions "<paste-id>" --limit 20
lpaste get-version "<paste-id>" "<version-id-ms>" > older-copy.txt
```

Compare two pastes or two versions of the same paste. Omit a version flag to use that side's current saved body. Both commands enforce the [combined input limit](architecture.md#versions-and-comparisons).

```bash
lpaste --json equal "<left-id>" "<right-id>"
lpaste diff "<left-id>" "<right-id>"
lpaste diff "<paste-id>" "<paste-id>" --left-version "<older-version-id-ms>" --right-version "<newer-version-id-ms>"
```

- `diff` exits with status 0 after a successful comparison, even when the bodies differ. Plain text uses the [GUI's line ending markers](dev/gui-notes.md#diff) on changed lines. JSON preserves the original line endings in `unified`.
- `equal` accepts the same arguments and skips diff generation. It exits with status 0 for a match and 1 for a mismatch. A failed request can also exit with status 1. In scripts, check for a valid JSON response with `"equal": false` before treating that status as a mismatch.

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

Run either script in a directory where you can create a new `localpaste-export/` folder. The scripts stop if it already exists, so a rerun cannot mix old and new files. They save `index.json` from every [metadata page](architecture.md#paste-routes) plus one `<safe-name>--<id>.json` file per paste with the current saved content and metadata.

Use a GUI or server that advertises [list pagination](architecture.md#paste-routes). On an older endpoint, `lpaste list --all` returns an error before printing rows. Upgrade the endpoint or use `lpaste list --limit` for a single page.

Pause edits during the export. If a request fails, the directory may contain a partial export. For a consistent snapshot that includes version history, use a [database backup](deployment.md#backups).

### PowerShell 5.1/7 example

```powershell
& {
    $ErrorActionPreference = 'Stop'
    $outDir = Join-Path (Get-Location) "localpaste-export"
    $utf8Encoding = [Text.UTF8Encoding]::new($false)
    $previousEncoding = [Console]::OutputEncoding
    New-Item -ItemType Directory -Path $outDir | Out-Null

    try {
        [Console]::OutputEncoding = $utf8Encoding
        $indexJson = lpaste --json list --all | Out-String
        if ($LASTEXITCODE -ne 0) { throw "Could not list pastes" }
        [IO.File]::WriteAllText((Join-Path $outDir "index.json"), $indexJson, $utf8Encoding)
        $items = $indexJson | ConvertFrom-Json

        foreach ($item in $items) {
            $id = [string]$item.id
            $name = [string]$item.name
            $safeName = ($name -replace '[^\w-]+', '-').Trim('-')
            if ([string]::IsNullOrWhiteSpace($safeName)) {
                $safeName = "paste"
            }

            $fileName = "{0}--{1}.json" -f $safeName.Substring(0, [Math]::Min($safeName.Length, 80)), $id
            $payload = lpaste --json get $id | Out-String
            if ($LASTEXITCODE -ne 0) { throw "Could not fetch $id" }
            [IO.File]::WriteAllText((Join-Path $outDir $fileName), $payload, $utf8Encoding)
        }
    } finally {
        [Console]::OutputEncoding = $previousEncoding
    }
}
```

The explicit encoding preserves native CLI Unicode output and writes UTF-8 without a BOM on both PowerShell versions. `index.json` remains an array for empty and single-paste stores.

### Bash example

This version uses `python3` only for JSON parsing and filename sanitization.

```bash
(
set -euo pipefail

out_dir="$PWD/localpaste-export"

mkdir "$out_dir" || exit 1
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
)
```

For plain text files, use the [exact UTF-8 extraction command](#search-and-retrieve-pastes) in the loop and change the extension to `.txt`.
