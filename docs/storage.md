# Storage Contract

LocalPaste keeps pastes, folders, and version history in one redb database under `DB_PATH`.

## What Survives What

Pastes, folders, and version history are committed durably and survive restarts. Delete undo does not.

- **Version history** is stored with the paste and persists across restarts. When a paste's content changes, the previous content is saved as a snapshot, subject to the interval and retention limits in [Version History Storage](#version-history-storage). Deleting a paste deletes its history, so history cannot bring a deleted paste back.
- **Delete undo** is a short GUI affordance, not a recovery mechanism. The GUI holds a deleted paste for about ten seconds so Undo can restore it. Database startup and GUI backend reinitialization discard everything still held, including live undo tokens, and a delete through the API or CLI is permanent immediately.
- **Backups** are separate database files, created by the GUI’s **Backup database** action, by `localpaste --backup`, at each server start when `AUTO_BACKUP` is set, or before a startup repair, and never on a schedule ([deployment.md](deployment.md#backups)). Restoring a backup taken before the deletion is the only way to recover a deleted paste. A backup holds the pastes and history that existed when it was taken; undo data inside a backup is discarded when it is opened.

## Choosing a database

A nonempty `DB_PATH` always selects that directory and disables automatic migration. Without it, new installations use the following locations.

| Platform | Database directory |
| --- | --- |
| Linux | `$XDG_DATA_HOME/localpaste/db` when absolute, otherwise `~/.local/share/localpaste/db` |
| macOS | `~/Library/Application Support/io.github.pszemraj.localpaste/db` |
| Windows | `%LOCALAPPDATA%\localpaste\db` |

On Linux and macOS, the GUI or standalone server automatically moves a lone default database from `~/.cache/localpaste/db` on first launch. It locks both locations, stages and opens a copy in the destination, and keeps the original as `data.redb.before-migration` in the old directory. Existing backups stay there too. Move any recovery files you want to keep out of the cache before clearing it. To recover, copy the original to a separate directory as `data.redb`, then open that directory using `DB_PATH`.

If staging fails and the destination is empty, LocalPaste continues using the original. Close any other writer before retrying. If two distinct stores exist, startup and CLI discovery stop and report the paths. Set `DB_PATH` to choose one. This also applies if the move stops after publishing the copy but before retiring the original. `lpaste` discovery follows the active location without moving files. An explicit server URL or `--no-discovery` bypasses discovery.

## Backend And File Layout

- Storage backend: `redb` 3.x.
- Database file: `DB_PATH/data.redb`.
- Writer coordination lock file: `DB_PATH/db.owner.lock`.
- Embedded GUI endpoint discovery file (GUI runtime only): `DB_PATH/.api-addr`.
- GUI window and session state (GUI runtime only, non-default `DB_PATH` only): `DB_PATH/gui-state.ron`. It is not part of the database or its backups; see [where GUI state lives](dev/gui-notes.md#startup-and-styling).

## Tables And Projections

Authoritative tables:

- `pastes`: full paste rows.
- `folders`: folder rows.
- `folders_deleting`: in-progress delete markers for folder-tree operations.

Derived projections and indexes (`pastes_meta` can be rebuilt from the paste rows; `pastes_by_updated` is kept current by each write and never rebuilt):

- `pastes_meta`: list/search/filter projection, including derived retrieval metadata (`kind`, compact `handle`, top `terms`).
- `pastes_meta_state`: projection schema marker; startup rebuilds `pastes_meta` from authoritative paste rows when the marker is missing or stale.
- `pastes_by_updated`: recency index keyed by `(reverse_millis, paste_id)`.

Retained history and delete-undo data (not reconstructible from the active paste rows):

- `paste_versions_meta`: newest-first historical snapshot metadata per paste.
- `paste_versions_content`: historical snapshot content keyed by `(paste_id, version_id_ms)`.
- `deleted_pastes`: GUI delete-undo staging rows keyed by undo token.
- `deleted_paste_versions_meta`: staged historical snapshot metadata keyed by undo token.
- `deleted_paste_versions_content`: staged historical snapshot content keyed by `(undo_token, version_id_ms)`.

## Version History Storage

A content-changing write archives the outgoing content as a snapshot in the same transaction, except when it matches the latest snapshot or the latest snapshot is younger than `LOCALPASTE_VERSION_INTERVAL_SECS`. The first change to a paste always records one. Retention pruning removes the oldest snapshot metadata and content rows in the same transaction. A write also prunes a history that exceeds a lowered `LOCALPASTE_VERSION_RETENTION_LIMIT`, even when it records no new snapshot. Both settings are listed in [security.md](security.md#environment-variables).

**Restore this version** in History, `lpaste restore` and the API's `restore` endpoint replace the body and language settings while keeping the paste's identity, title, tags and folder. Restore archives the outgoing saved state and any distinct editor draft, even within the snapshot interval. It keeps the selected and intervening snapshots and applies normal retention once, newest first. With a limit of one, only the latest recovery snapshot survives. The entire restore commits together.

**Hard reset** is destructive and available only through the CLI and API. It removes the selected snapshot and all newer snapshots from history and keeps no recovery copy of the outgoing paste.

### Delete Undo Staging

A GUI delete moves the paste and its snapshots into the `deleted_*` tables in the same transaction that removes the active rows and updates folder projections. Undo restores them by token. The GUI worker discards tokens that expire or exceed its undo limit, and startup discards the rest as described in [What Survives What](#what-survives-what). Discarding a token removes the paste and its snapshots permanently.

## Compatibility Policy

LocalPaste is pre-stable: a database written by an earlier version is not guaranteed to open in a later one, and moving the default directory does not convert old row formats. Startup rebuilds `pastes_meta` when its schema marker is missing or stale, but paste rows written in an older layout can make startup fail or leave the affected pastes unreadable, and a legacy sled directory (no `data.redb`) is refused with an error. If an existing database is rejected, point `DB_PATH` at a fresh directory.

### Startup Repair

When an existing database needs schema or projection repair, startup first writes a backup using the [backup layout](deployment.md#backups); if that backup fails, startup aborts instead of repairing in place. Repair rebuilds an outdated or missing `pastes_meta` projection from the paste rows, so content, language, and manual-language flags are preserved. Every startup also clears folder delete markers and repairs orphaned folder references in place, without a backup; a failed folder repair is logged and startup continues. The projection implements the [detection and retrieval rules](language-detection.md#filter-and-search-semantics) and its version is `CURRENT_PASTES_META_SCHEMA_VERSION` in `crates/localpaste_core/src/db/paste/mod.rs`.

### For Contributors

Row-shape changes are not migrated before the stable release: prefer the current schema and a fresh `DB_PATH` over a broad migration for older development builds. A temporary reader fallback must stay local to its decode helper, have regression coverage, give new fields deterministic defaults, and be cheap to delete. The existing fallbacks cover `pastes`, `pastes_meta`, and `paste_versions_meta` rows that predate the language, manual-language, and derived-metadata fields; they protect development databases and are not a compatibility guarantee. Bump `CURRENT_PASTES_META_SCHEMA_VERSION` whenever the persisted `PasteMeta` projection changes.

## Durability and Atomicity

redb write transactions are commit-durable; no separate flush is required. Coupled multi-table operations share one write transaction.

```mermaid
flowchart TD
    W["Write request (create/update/delete/move)"] --> T["Open single redb write transaction"]
    T --> C["Update authoritative + derived tables"]
    C --> K{"commit() succeeds?"}
    K -- yes --> OK["All changes visible atomically"]
    K -- no --> ABORT["No partial rows committed"]

    R["Read request (list/search/meta)"] --> I["Read from authoritative/metadata tables"]
```

## Operational Expectations

A database has one writer process at a time; a second process fails to open the same `DB_PATH`.

- Do not run `localpaste-gui` and standalone `localpaste` concurrently on the same `DB_PATH`.
- If the GUI owns a DB, use its embedded API for CLI/automation access instead of starting standalone `localpaste` on that path.
- For isolated local testing, use distinct `DB_PATH` directories.
