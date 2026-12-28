# Storage Contract

LocalPaste keeps pastes, folders, and version history in one redb database under `DB_PATH`.

## What Survives What

Pastes, folders, and [version history](#version-history-storage) survive restarts.

Deleting a paste removes its history. GUI deletes support [undo for about ten seconds](#delete-undo-staging). Deletes through the API or CLI are permanent immediately. Once undo is unavailable, recovery requires a [backup](deployment.md#backups) from before the deletion.

## Choosing a database

A nonempty `DB_PATH` always selects that directory and disables automatic migration. Without it, new installations use the following locations.

| Platform | Database directory |
| --- | --- |
| Linux | `$XDG_DATA_HOME/localpaste/db` when absolute, otherwise `~/.local/share/localpaste/db` |
| macOS | `~/Library/Application Support/io.github.pszemraj.localpaste/db` |
| Windows | `%LOCALAPPDATA%\localpaste\db` |

On Linux and macOS, the GUI or standalone server automatically moves a lone default database from `~/.cache/localpaste/db` on first launch. It locks both locations, stages and opens a copy in the destination, and keeps the original as `data.redb.before-migration` in the old directory. Existing backups stay there too. Move recovery files you want to keep out of the cache before clearing it. The [backup restore steps](deployment.md#backups) also work for the original file kept during migration.

If staging fails and the destination is empty, LocalPaste continues using the original. Close any other writer before retrying. If two distinct stores exist, startup and [CLI discovery](cli-gui-workflows.md#connect-to-the-running-gui) stop and report the paths. Set `DB_PATH` to choose one. This also applies if the move stops after publishing the copy but before retiring the original.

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
- `pastes_meta_state`: projection schema marker used by [startup repair](#startup-repair).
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

A GUI delete moves the paste and its snapshots into the `deleted_*` tables in the same transaction that removes the active rows and updates folder projections. Undo restores them by token. The GUI worker permanently discards staged data when a token expires or exceeds its undo limit. Database startup and GUI backend reinitialization discard all remaining tokens, including those in a restored backup.

## Compatibility Policy

LocalPaste can reject older databases or leave individual pastes unreadable. Moving the default directory leaves row formats intact. Legacy sled directories without `data.redb` are refused. If an existing database is rejected, point `DB_PATH` at a fresh directory.

### Startup Repair

When the projection schema marker is missing or stale, startup writes a [backup](deployment.md#backups) before rebuilding `pastes_meta` from the paste rows. It preserves content, language and manual-language flags. Startup aborts if that backup fails. On every startup, LocalPaste clears folder delete markers and repairs orphaned folder references in place without a backup. Folder repair failures are logged and startup continues. The projection follows the [detection and retrieval rules](language-detection.md#filter-and-search-semantics).

### For Contributors

Use the current schema and a fresh `DB_PATH` for development builds. Keep temporary reader fallbacks in their decode helpers with regression coverage and deterministic defaults. Existing fallbacks cover `pastes`, `pastes_meta`, and `paste_versions_meta` rows that predate language, manual-language, and derived-metadata fields. Bump `CURRENT_PASTES_META_SCHEMA_VERSION` in [`paste/mod.rs`](../crates/localpaste_core/src/db/paste/mod.rs) whenever the persisted `PasteMeta` projection changes.

## Durability and Atomicity

redb write transactions are durable on commit. Coupled multi-table operations share one write transaction.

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

One writer process can open a database at a time. Use the GUI's embedded API for CLI or automation access when it owns the store. Use separate `DB_PATH` directories for concurrent writers and isolated tests. See [lock recovery](deployment.md#lock-safety) if startup reports that another writer holds the lock.
