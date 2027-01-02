# LocalPaste Architecture

## System at a glance

| Crate | Binaries | Role |
| --- | --- | --- |
| [`localpaste_core`](../crates/localpaste_core) | library only | Config, models, storage, transaction helpers, invariants, detection and classification |
| [`localpaste_gui`](../crates/localpaste_gui) | `localpaste-gui` | Desktop interface, background workers, editor and embedded API |
| [`localpaste_server`](../crates/localpaste_server) | `localpaste` | Headless HTTP API, shared Axum routes and middleware, embedded server helper |
| [`localpaste_cli`](../crates/localpaste_cli) | `lpaste` | HTTP client that can discover the GUI's embedded API |
| [`localpaste_tools`](../crates/localpaste_tools) | `generate-test-data`, `check-loc`, `check-ast-dupes` | Test fixtures, line-count policy, duplicate and dead-symbol audit |

```mermaid
flowchart LR
    GUI["localpaste-gui"] -->|"commands/events"| GUIB["GUI backend worker"]
    GUI -->|"embedded API"| ES["EmbeddedServer (axum)"]
    ES -->|"committed change"| GUI
    GUIB -->|"latest queries"| SEARCH["Sidebar and picker workers"]
    SEARCH --> CORE
    CLI["lpaste"] -->|"HTTP"| ES
    CLI -->|"HTTP"| HS["localpaste (headless server)"]
    TOOLS["generate-test-data"] --> CORE["localpaste_core"]
    ES --> CORE
    HS --> CORE
    GUIB --> CORE
    CORE --> DB[("redb (data.redb)")]
    ES -->|"publish"| DISC[".api-addr discovery file"]
    CLI -->|"read"| DISC
```

## Runtime topologies

Both processes use the same [Axum routes and middleware](../crates/localpaste_server/src/lib.rs) and [access policy](security.md). Choose [one writer per database](storage.md#operational-expectations).

### GUI-primary topology

`localpaste-gui` runs the UI, [backend workers](#gui-save-pipeline) and [embedded API](../crates/localpaste_server/src/embedded.rs) in one process. The [listener](config_reference.env) can serve direct clients even when [CLI discovery](#discovery-and-trust) fails. If API startup fails, the GUI reports the outage in the status bar. Local editing and saving still work, but Copy Link and CLI access require a working API.

### Headless topology

`localpaste` binds the configured address and serves requests until shutdown. The shared HTTP server stops accepting connections on shutdown and gives active requests two seconds to drain before closing stalled connections. See [running the server as a service](deployment.md).

## Read and write paths

The [HTTP handlers](../crates/localpaste_server/src/handlers/paste.rs), GUI backend and fixture generator share [core storage](../crates/localpaste_core/src/db/mod.rs). See [transaction boundaries](storage.md#durability-and-atomicity), [edit locks](dev/locking-model.md) and [request size limits](security.md#request-size).

### Paste routes

| Request | Behavior |
| --- | --- |
| `POST /api/paste` | Create a paste from JSON with a required `content` string. Optional fields include `name`, `tags` and [language settings](language-detection.md#detection-flow). Unknown fields return `422 Unprocessable Entity` without creating a paste. |
| `GET /api/paste/:id` | Return the full paste, including its body. |
| `PUT /api/paste/:id` | Apply the supplied fields to the current paste. Unknown fields return `422 Unprocessable Entity` and leave the paste unchanged. An edit and a [folder move](dev/locking-model.md#write-order) can share the same request. |
| `DELETE /api/paste/:id` | [Permanently delete the paste and its history](storage.md#delete-undo-staging). |
| `GET /api/pastes` or `GET /api/pastes/meta` | List [metadata](storage.md#tables-and-projections), newest update first. |
| `GET /api/search?q=...` or `GET /api/search/meta?q=...` | [Search](language-detection.md#search-matching-and-ranking) using `q` and optional `language` and `case_sensitive`. Only the first route searches bodies. Both return metadata. |

List and search return arrays of [`PasteMeta`](../crates/localpaste_core/src/models/paste.rs). Each row includes `content_len` in UTF-8 bytes and `derived` search metadata. Fetch the individual paste for `content` and `language_is_manual`. The list and search routes without `/meta` also return `x-localpaste-response-shape: meta-only`.

List and search accept `limit` (default 50, maximum 100). List responses include `X-LocalPaste-List-Pagination: cursor-v1` even when the result is empty or fits on one page. With more rows available, pass the value of `X-LocalPaste-Next-Cursor` as the URL-encoded `cursor` query parameter on the next request with the same filter. Stop when that cursor header is absent. Each page reflects the store when requested.

### Creating and updating a paste

Send `Content-Type: application/json`. The HTTP create, update and duplicate routes accept names up to 1,024 UTF-8 bytes. An explicit empty `content` string is valid. For example, this request body for `POST /api/paste` creates a named paste with two tags.

```json
{"name":"build notes","content":"cargo test --workspace","tags":["rust","build"]}
```

Use the returned `id` in `PUT /api/paste/:id`. Sending `{"tags":["rust","ci"]}` replaces the complete tag list and keeps the title and body. Send `{"tags":[]}` to remove all tags. JSON `null` has the same effect as omitting an optional field. To unpin a language, use [`language_is_manual`](language-detection.md#detection-flow).

While the GUI has the paste open, reads return the saved state and updates return [`423 Locked`](dev/locking-model.md#error-surface-contract).

### Deprecated folder routes

Use tags, search and smart filters for new workflows. The [folder handlers](../crates/localpaste_server/src/handlers/folder.rs) support `GET /api/folders`, `POST /api/folder`, `PUT /api/folder/:id` and `DELETE /api/folder/:id`. See [folder moves and subtree deletion](dev/locking-model.md#write-order).

Folder routes, nonblank `folder_id` filters on list or search, and paste writes supplying a `folder_id` value return [deprecation headers](../crates/localpaste_server/src/handlers/deprecation.rs) on success. The advertised sunset is December 31, 2027.

### Versions and comparisons

`GET /api/paste/:id/versions` lists [snapshot metadata](storage.md#version-history-storage) newest first (default 50, maximum 1,000). Fetch a snapshot at `GET /api/paste/:id/versions/:version_id_ms`. Append one of these suffixes to that snapshot path for [recovery](cli-gui-workflows.md#compare-and-recover-versions).

| Method and suffix | Result |
| --- | --- |
| `POST /restore` | Restore in place and return the paste. No request body is needed. |
| `POST /duplicate` | Return a new paste. Send an empty body or a JSON object such as `{"name":"recovered-snapshot"}`. Other payload shapes, malformed JSON and invalid name types return `400`. |
| `GET /reset-hard` | Preview the number of snapshots to remove in `snapshots_to_remove`. |
| `POST /reset-hard` | Apply the reset and return the updated paste. |

`POST /api/diff` and `POST /api/equal` take JSON objects named `left` and `right`, each containing `paste_id` and optionally `version_id_ms`. Both [resolve the pair in one read transaction](../crates/localpaste_core/src/db/paste/compare.rs). Distinct references above 1 MiB combined return `413 Payload Too Large`. Identical references require an existence check but bypass the size limit.

Both return `equal`. Only `diff` computes the `unified` array. Each line begins with a space for context, `-` for a removal or `+` for an addition and retains its original line ending. An `@@` entry marks the gap between groups of changes. Identical bodies return an empty array. The GUI and API use the same [one-second diff budget](../crates/localpaste_core/src/diff.rs). A large unmatched region may appear as one block of removed lines followed by one block of added lines.

## GUI save pipeline

The sidebar and picker each have a read-only worker with room for one pending query. Changing the input replaces that query and cancels the previous scan at the next row. Refreshing the same query lets the scan finish and queues one follow-up.

For a [manual backup](deployment.md#backups), the backend captures a read transaction in command order. A separate thread writes and publishes that snapshot while the backend continues to open and save pastes. Later edits stay out of the snapshot. Shutdown waits for publication before releasing the database lock.

[Committed API writes](../crates/localpaste_gui/src/app/api_refresh.rs) invalidate query caches, wake the UI and refresh the sidebar and open picker. See [picker refresh behavior](dev/gui-notes.md#search-and-paste-picker) for local edits. The GUI requests a sidebar refresh 30 seconds after the last request, or immediately on regaining focus if at least two seconds have passed since that request. Only one list request can be pending at a time. Local writes invalidate older list and search results. Searches also discard results for outdated queries or filters.

[Autosave](../crates/localpaste_gui/src/app/state_ops/save.rs) sends changes after the editing delay, including while the window is covered or minimized. [Manual Save](../crates/localpaste_gui/src/app/deferred_saves.rs) keeps the latest requested snapshot while an earlier write is pending. Later typing and Undo leave that snapshot intact and stay unsaved until their own write. When both the body and language change, the GUI saves them in one transaction so the previous version retains its language and Auto examines the new text. Other metadata can save independently. The [backend worker](../crates/localpaste_gui/src/backend/worker.rs) checks the editor rope's byte length against [`MAX_PASTE_SIZE`](config_reference.env) before allocating a string for storage.

On Wayland the compositor can withhold redraws while the window is hidden. The [native event loop](../crates/localpaste_gui/src/wayland.rs) wakes at the next edit deadline and checks outstanding write replies on the UI thread. It uses the same editor and save rules as a rendered frame. With no edit or write pending, autosave adds no timer.

[Closing the window](dev/gui-notes.md#closing-the-window) gives the live editor a chance to finish its work. Once the framework begins [shutdown](../crates/localpaste_gui/src/app/shutdown.rs), the final flush is best effort. If input is still queued, the flush stops at the first Cut because the clipboard can no longer receive the selection. The GUI waits up to five seconds for the worker to acknowledge shutdown.

```mermaid
sequenceDiagram
    participant UI as GUI App
    participant W as Backend Worker
    participant DB as redb

    loop while saves are pending and time remains
        UI->>W: send dirty content or metadata
        W->>DB: commit each save
        W-->>UI: save result
    end
    break native close with unsaved edits
        UI->>UI: cancel close and retain draft
    end
    UI->>W: request shutdown
    W->>DB: finish queued writes
    alt worker acknowledges shutdown
        W-->>UI: ShutdownComplete
    else failure or timeout
        UI->>UI: log shutdown failure
    end
```

## Discovery and trust

The [CLI resolver](../crates/localpaste_cli/src/discovery.rs) chooses an endpoint for each command. See [connection examples](cli-gui-workflows.md#connect-to-the-running-gui).

```mermaid
sequenceDiagram
    participant API as LocalPaste API
    participant FS as Filesystem
    participant CLI as lpaste

    CLI->>CLI: check --server / LP_SERVER
    alt explicit endpoint provided
        CLI->>API: send request to explicit endpoint
    else --no-discovery
        CLI->>API: use default loopback endpoint
    else discovery enabled
        CLI->>FS: resolve database directory
        alt store selection fails
            CLI->>CLI: report error and stop
        else directory selected
            CLI->>FS: read .api-addr
            opt loopback HTTP candidate
                CLI->>API: probe /store/{id}/api/pastes/meta?limit=1
                API-->>CLI: status and identity headers
            end
            alt probe valid
                CLI->>API: send request under the same /store/{id} prefix
            else missing, invalid or stale
                CLI->>CLI: report error and stop
            end
        end
    end
```

The GUI writes the listener URL to `DB_PATH/.api-addr`. Only after a successful write does the [embedded server](../crates/localpaste_server/src/embedded.rs) also serve requests under `/store/{id}`. If publication fails, the GUI logs a warning. The ordinary `/api` routes remain available with an [explicit server URL](cli-gui-workflows.md#connect-to-the-running-gui).

The GUI and CLI independently [derive a store ID](../crates/localpaste_core/src/config.rs) by hashing the canonical database directory path. The CLI uses the store prefix for the probe and every discovered request. A different LocalPaste store that takes over the same port after the probe cannot handle the command.

Discovered endpoints must use HTTP with a loopback host and return `200` from `/store/{id}/api/pastes/meta?limit=1` with JSON content type, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, and `x-localpaste-server: 1` headers.

The probe must receive complete headers within 16 KiB. It uses 250 ms timeouts for connection, read and write operations. The headers identify a compatible API but do not authenticate the local process. The CLI connects directly to the chosen endpoint, ignoring system and environment proxy settings and refusing HTTP redirects.
