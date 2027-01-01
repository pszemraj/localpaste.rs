# Storage Contract

LocalPaste keeps pastes, folders, and version history in one redb database under `DB_PATH`.

## Choosing a database

Set [`DB_PATH`](config_reference.env) to a nonblank directory path to disable automatic migration. Leave it unset to use the platform default. In a shell, write `DB_PATH="$HOME/path with spaces/db"` so the shell expands the variable and removes the quotes. For a launcher or settings panel that sets environment values directly, enter an absolute path or use `~/` without surrounding quotes. LocalPaste rejects a literal variable such as `$HOME` in the first path component.

| Platform | Database directory |
| --- | --- |
| Linux | `$XDG_DATA_HOME/localpaste/db` when absolute, otherwise `~/.local/share/localpaste/db` |
| macOS | `~/Library/Application Support/io.github.pszemraj.localpaste/db` |
| Windows | `%LOCALAPPDATA%\localpaste\db`, or `~\.cache\localpaste\db` if `LOCALAPPDATA` is unset or blank |

On Linux and macOS, the GUI or standalone server migrates a lone redb store from `~/.cache/localpaste/db` on startup. It locks both locations, stages a copy in the destination and runs [startup repair](#startup-repair) on that copy. It then renames the original to `data.redb.before-migration` in the old directory and publishes the copy as `data.redb` in the destination. Copy the recovery file and any existing backups out of the cache before clearing it.

- Allow space for a copy of the database plus any growth during repair. A retry discards partial copies. It can reuse space from a completed stage after verifying the original read-only. If the original needs crash recovery, LocalPaste keeps the completed stage until it validates a fresh copy. That requires space for both. If the disk fills, free space outside both store directories before restarting.
- A busy source or destination blocks migration. Close the other writer and retry. If LocalPaste cannot stage a copy and the cache is still the only usable store, it tries to open the cache in place. The cache still needs enough space for any required [startup repair](#startup-repair). Migration retries on the next launch.
- After an interruption, start the GUI or standalone server again. The temporary hard link `.data.redb.migration-source` identifies the original, so the retry includes later edits to that file. If the original was already retired, startup finishes publishing the prepared copy.
- If startup reports that it cannot verify the cache database read-only, keep the completed `.data.redb.migrating` file. Follow the error message to open the original with `DB_PATH` set to the cache directory. After checking the data, close the writer and unset `DB_PATH` to retry the move.
- If the cache disappears or is replaced during a move, startup and CLI discovery can stop with a recovery path. Follow the [backup restore steps](deployment.md#restore-a-backup) with the indicated file (`.data.redb.migrating` in the destination or the source link in the cache) as the snapshot. Keep both directories until you verify the copy. If discovery reports a broken database link, restore its target or set `DB_PATH` to the active store.
- If the locations contain distinct stores, startup and CLI discovery stop and report both paths. The message identifies an empty cache when LocalPaste can verify its contents. Set `DB_PATH` to the directory you want to open. For the migrated store, use the path in the table above. Give `lpaste` the same `DB_PATH` for GUI discovery or [set the server URL explicitly](cli-gui-workflows.md#connect-to-the-running-gui).
- If the migrated store is missing and the recovery file remains, default startup stops and reports any separate cache store and evidence of backups at the destination. Check the prior home directory, `XDG_DATA_HOME` and backups of the migrated store first, since `data.redb.before-migration` contains only data from before the move. Apply the [backup restore steps](deployment.md#restore-a-backup) to inspect a copy in a separate directory.

The GUI shows a dialog if startup cannot select, migrate or open the database.

## Backend and file layout

- `DB_PATH/data.redb` holds the database in redb 3.x format. On Unix, LocalPaste creates new databases and backups with owner-only permissions and removes group and other permissions when opening an existing database. It logs a warning if the filesystem prevents that change.
- `DB_PATH/db.owner.lock` coordinates writers and records whether a database was opened successfully in this directory.
- `DB_PATH/.api-addr` serves [GUI endpoint discovery](architecture.md#discovery-and-trust).
- [GUI session state](dev/gui-notes.md#startup-and-styling) lives outside the database.

## Tables and projections

The `pastes` and `folders` tables hold the complete rows. A marker in `folders_deleting` blocks assignment to that folder until [startup repair](#startup-repair) clears it. [Folder tree deletion](dev/locking-model.md#write-order) creates and clears its markers in the same transaction, leaving none behind at commit.

- `pastes_meta` projects paste rows for listing, searching and filtering, including `kind`, a compact `handle`, and top `terms`.
- `pastes_meta_state` holds the projection schema marker used by [startup repair](#startup-repair).
- `pastes_by_updated` indexes paste recency by `(reverse_millis, paste_id)` and is maintained on each write.

History and delete undo depend on separate stored rows.

- `paste_versions_meta` stores each paste's historical snapshot metadata with newest first.
- `paste_versions_content` stores snapshot bodies by `(paste_id, version_id_ms)`.
- `deleted_pastes` stages GUI delete-undo rows by token.
- `deleted_paste_versions_meta` stages snapshot metadata by undo token.
- `deleted_paste_versions_content` stages snapshot bodies by `(undo_token, version_id_ms)`.

## Version history storage

Create a paste containing `alpha`, replace it with `beta` and save. The current paste contains `beta` and the newest snapshot contains `alpha`. Each snapshot keeps the body, language and whether it was pinned. The title, tags and folder belong to the current paste. For whole-store recovery, keep a separate [database backup](deployment.md#backups).

A normal edit can archive the outgoing body in the same transaction as the change. It skips empty bodies and text identical to the latest snapshot. Clearing the editor and saving can therefore archive the text you cleared. Replacing the empty body later adds no empty snapshot.

By default, contiguous insertions share a five-minute snapshot interval, including appends of any length. A deletion or replacement can archive the previous body immediately. This preserves text when a series of saves removes a block one word or line at a time. Every save updates the current paste, even when the previous body gets no separate snapshot.

Set `LOCALPASTE_VERSION_INTERVAL_SECS=0` to archive every distinct nonempty outgoing body. An explicit positive interval limits all regular edits, including replacements and clears. The interval runs from the latest nonempty snapshot. An empty recovery snapshot leaves that interval unchanged. If the clock moves back, the next edit can archive immediately.

Each retained snapshot stores a full body, so frequent snapshots of large pastes increase both database and [backup](deployment.md#backups) sizes. Retention keeps up to 1,000 snapshots by default and removes the oldest snapshots first. After you explicitly lower `LOCALPASTE_VERSION_RETENTION_LIMIT`, the next update to each paste prunes its history even if only its metadata changes. Bulk reassignment during folder deletion skips this step. See the [defaults and valid ranges](config_reference.env).

[Restore](cli-gui-workflows.md#restore-or-duplicate) replaces the body and language settings on the existing paste. The GUI also saves pending title and tag edits in that transaction. Restore archives the outgoing saved state first, then any distinct editor draft, even within the snapshot interval. It can preserve an empty body. It skips recovery snapshots that match the target or duplicate the most recent snapshot in both content and language settings. Retention then keeps the newest snapshots across the old history and the new recovery snapshots. With a limit of one, only the newest snapshot survives.

The current [paste size limit](security.md#request-size) applies to the target and unsaved body changes. Restore can archive a saved body that exceeds a lowered limit.

Duplicating a snapshot creates an unfiled paste with the saved body and language settings, a new ID, no tags and no history. The source stays unchanged. Supply a name or let LocalPaste generate one.

Hard reset discards the selected snapshot, newer snapshots and older snapshots that exceed retention. The selected body and language settings become the head. The outgoing state has no recovery snapshot. Preview the removal count before [applying a hard reset](cli-gui-workflows.md#preview-a-hard-reset).

## Delete undo staging

Click **Undo** in the GUI notification within eight seconds. Only the eight most recent pending deletions are available. Undo restores the paste and its history. If the original folder is gone or marked for deletion, the paste returns to Unfiled.

The [GUI worker](../crates/localpaste_gui/src/backend/worker/paste.rs) moves the paste and snapshots to the `deleted_*` tables in the transaction that removes the active rows and updates folder counts. A [successful restore](../crates/localpaste_core/src/db/delete_undo.rs) consumes the token. The worker expires tokens after ten seconds or evicts the oldest when the queue fills. Database startup and GUI backend reinitialization discard remaining tokens, including any in a restored backup.

If a historical body is missing, the GUI completes the deletion without Undo and reports it. API and CLI deletes are always permanent. Once Undo is unavailable, recovery requires a [backup](deployment.md#backups) from before deletion.

## Compatibility policy

LocalPaste can reject older databases or leave individual pastes unreadable. Moving the default directory leaves row formats intact. Legacy sled directories without `data.redb` are refused. If an existing database is rejected, point `DB_PATH` at a fresh directory.

An older build may discard snapshots above its lower per-paste retention limit on the next edit. To run an older build, first take a [database backup](deployment.md#backups) and set `DB_PATH` in that build to a separate copy.

LocalPaste initializes a new store in a private staging directory and publishes `data.redb` after initialization is complete. On filesystems without exclusive rename, a retry can resume publication from a completed `.data.redb.initialized` file. For a damaged `data.redb` in an existing store, restore a [verified backup](deployment.md#restore-a-backup). An abandoned `.localpaste-initialization-*` directory from an interrupted first launch is safe to remove after closing the writer.

Before creating a database or migrating a cache store into an apparently empty directory, LocalPaste checks for evidence of an earlier database. Default discovery also checks the former cache location before treating a missing store as a fresh install. An initialization record, adjacent backup, GUI state, API discovery data, migration file or completed snapshot in the matching [managed backup series](deployment.md#backups) stops startup. LocalPaste checks the configured backup destination even when the entire database directory is missing. An interrupted [migration](#choosing-a-database) can still resume with its staged copy.

### Startup repair

If the `pastes` table is missing, LocalPaste refuses to open the store. [Restore a verified backup](deployment.md#restore-a-backup) to a separate directory.

For a missing supporting table or a missing or stale projection schema marker, startup backs up the database before repair. If the backup runs out of disk space or reaches a disk quota and every required table is present, LocalPaste warns and rebuilds only the derived indexes without a backup. This rebuild leaves the saved paste and version rows intact. Free space and retry if the rebuild also fails. Other backup failures, including any failure when a required table is missing, stop startup.

The copy uses the [normal filename format](deployment.md#backups) in `.localpaste-schema-backups` under the database directory. Startup retains the two most recent completed snapshots in this series. Configured backup destinations and retention apply separately to normal backups. To preserve a schema backup indefinitely, copy it out of the series. During a default-store move, the original database serves as the pre-repair backup.

If either `pastes_meta` or `pastes_by_updated` is missing, startup rebuilds both indexes even when the schema marker was current. Rebuilding leaves the source rows intact and uses the [detection and retrieval rules](language-detection.md#filter-and-search-semantics). When a paste cannot be decoded, LocalPaste logs its ID, keeps any previous metadata without body-derived fields, and continues rebuilding the readable rows.

LocalPaste clears folder delete markers at startup and stops if that fails. Once the markers are clear, it checks for missing parents, folder cycles, orphaned paste assignments and incorrect paste counts. The assignment scan reads canonical rows and skips over length-prefixed bodies. Repairing a specific orphan or rebuilding the metadata index still loads the affected text. These repairs run directly on the database. If folder reconciliation fails, LocalPaste logs the error and continues.

### For contributors

Use the current schema and a fresh `DB_PATH` for development builds. Keep temporary reader fallbacks in their decode helpers with regression coverage and deterministic defaults. Existing fallbacks cover `pastes`, `pastes_meta`, and `paste_versions_meta` rows that predate language, manual-language, and derived-metadata fields. Bump `CURRENT_PASTES_META_SCHEMA_VERSION` in [`paste/mod.rs`](../crates/localpaste_core/src/db/paste/mod.rs) whenever the persisted `PasteMeta` projection changes.

## Durability and atomicity

A [write transaction](../crates/localpaste_core/src/db/transactions.rs) commits changes to [pastes](../crates/localpaste_core/src/db/paste/mod.rs), history, [folder counts](../crates/localpaste_core/src/db/folder.rs) and indexes together. Readers see the state before or after the commit. redb makes the changes durable on commit.

Before committing a write or [publishing a backup](deployment.md#destination-and-retention), LocalPaste checks that the database path still points to the file it opened. A failed check leaves existing backups in place. If a sync or backup tool moves or replaces the file, keep any unsaved draft and restore the original file to its path before retrying. Stop or reconfigure tools that replace database files while LocalPaste is running.

After an I/O failure, fix the storage problem and retry the save or request. Once active transactions have finished, the next read or write reopens the same file under the existing owner lock. LocalPaste never replays a failed write automatically.

## Operational expectations

Only one writer can open a database at a time. Use the [embedded API](architecture.md#gui-primary-topology) to work with an open GUI or separate `DB_PATH` directories for concurrent writers. See [lock recovery](deployment.md#lock-safety) for startup conflicts.
