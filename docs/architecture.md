# LocalPaste Architecture

## System at a glance

| Crate | Binaries | Role |
| --- | --- | --- |
| [`localpaste_core`](../crates/localpaste_core) | library only | Config, models, storage, transaction helpers, invariants, detection and classification |
| [`localpaste_gui`](../crates/localpaste_gui) | `localpaste-gui` | Desktop app and primary interface: app shell, backend worker, editor flows, embedded API |
| [`localpaste_server`](../crates/localpaste_server) | `localpaste` | Headless HTTP API for automation; Axum routing, middleware, handlers, and the embedded server helper |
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
    TOOLS["generate-test-data / check-loc / check-ast-dupes"] --> CORE["localpaste_core"]
    ES --> CORE
    HS --> CORE
    GUIB --> CORE
    CORE --> DB[("redb (data.redb)")]
    GUI --> DISC[".api-addr discovery file"]
    CLI --> DISC
```

## Runtime topologies

The GUI and standalone server each open the [selected store](storage.md#choosing-a-database) as its [only writer](storage.md#operational-expectations). Both use the [Axum routes and middleware](../crates/localpaste_server/src/lib.rs) and [HTTP access policy](security.md).

### GUI-primary topology

`localpaste-gui` runs the UI, [backend workers](#gui-save-pipeline) and [embedded API](../crates/localpaste_server/src/embedded.rs) in one process. If the configured address is in use, the embedded server tries a free port on the same interface. It publishes its address in `DB_PATH/.api-addr` for [CLI discovery](#discovery-and-trust).

### Headless topology

`localpaste` binds the configured address and serves requests until shutdown. See [running the server as a service](deployment.md).

## Read and write paths

API handlers, the GUI backend and data generation tools share the [core database](../crates/localpaste_core/src/db/mod.rs). [Transactions](../crates/localpaste_core/src/db/transactions.rs) update [paste records](../crates/localpaste_core/src/db/paste/mod.rs), [folder counts](../crates/localpaste_core/src/db/folder.rs) and [indexes together](storage.md#durability-and-atomicity). The [locking model](dev/locking-model.md) covers edit conflicts across these paths.

Folder routes emit deprecation headers. The GUI uses smart filters and search, while the [shared folder operations](../crates/localpaste_core/src/folder_ops.rs) enforce folder assignment and deletion rules.

- List and search responses contain [metadata](storage.md#tables-and-projections). Fetch `/api/paste/:id` for the full paste.
- `/api/search` searches all fields and `/api/search/meta` searches metadata. The GUI also offers Title and Body scopes. See [filters, matching and ranking](language-detection.md#filter-and-search-semantics).
- `/api/paste/:id/versions` and its subpaths support [listing, fetching, restoring, resetting and duplicating snapshots](cli-gui-workflows.md#compare-and-recover-versions). [Version history](storage.md#version-history-storage) describes when snapshots are created and pruned.
- `/api/diff` and `/api/equal` compare current or historical references. Distinct references above 1 MiB combined return `413 Payload Too Large`. Identical references require an existence check but bypass the size limit. Diff generation has a one-second budget. A large unmatched region may appear as one block of removed lines followed by one block of added lines. The GUI uses the same algorithm.

## GUI save pipeline

The GUI backend runs selection and writes independently of searches. The sidebar and picker each have a read-only worker with room for one pending query. New input replaces that query and cancels the previous scan at the next row. Both workers and the list cache observe a shared counter. Each committed embedded API mutation advances the counter and requests a repaint. The GUI coalesces notifications, refreshes the list and open searches, and discards obsolete replies.

[Autosave and manual saves](../crates/localpaste_gui/src/app/state_ops.rs) send separate content and metadata commands to the [backend worker](../crates/localpaste_gui/src/backend/worker.rs). [Shutdown](../crates/localpaste_gui/src/app/shutdown.rs) waits for accepted input to reach a paste that is still loading. The final save is best effort.

```mermaid
sequenceDiagram
    participant UI as GUI App
    participant W as Backend Worker
    participant DB as redb

    UI->>UI: detect dirty content/metadata on exit
    UI->>W: enqueue final content save (forced)
    UI->>W: enqueue final metadata save (forced)
    UI->>W: send Shutdown{flush=true} (compatibility flag)
    alt saves and shutdown complete before timeout
        W->>DB: process queued saves and commit each mutation
        W-->>UI: ShutdownComplete
    else dispatch, save, or shutdown fails
        UI->>UI: log failure or pending unsaved state
    end
```

## Discovery and trust

The [CLI resolver](../crates/localpaste_cli/src/discovery.rs) checks for an explicit endpoint before probing. See [connection examples](cli-gui-workflows.md#connect-to-the-running-gui).

```mermaid
sequenceDiagram
    participant API as LocalPaste API
    participant FS as Filesystem
    participant CLI as lpaste

    CLI->>CLI: check --server / LP_SERVER
    alt explicit endpoint provided
        CLI->>API: send request to explicit endpoint
    else no explicit endpoint
        CLI->>FS: read .api-addr
        CLI->>API: probe /api/pastes/meta?limit=1
        CLI->>CLI: validate LocalPaste identity headers
        alt probe valid
            CLI->>API: use discovered endpoint
        else probe invalid/stale
            CLI->>CLI: fall back to default local endpoint
        end
    end
```

Discovered endpoints must use HTTP with a loopback host and return `200` from `/api/pastes/meta?limit=1` with JSON content type, `X-Content-Type-Options: nosniff`, `X-Frame-Options: DENY`, and `x-localpaste-server: 1` headers.

The probe uses 250 ms connection/read/write timeouts. These checks reject stale or unrelated endpoints; the headers identify a compatible API but do not authenticate a local process.
