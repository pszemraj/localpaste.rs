# Locking Model

The [filesystem lock](../../crates/localpaste_core/src/db/lock.rs) enforces [database ownership](../storage.md#operational-expectations). Within the GUI process, edit locks protect open pastes from API writes and bulk folder changes.

## Paste edit lock semantics

The [`PasteLockManager`](../../crates/localpaste_server/src/locks.rs) identifies owners by `LockOwnerId`. A paste can have multiple owners and remains locked until all owners release it.

- `acquire(paste_id, owner_id)` is idempotent for the same owner and paste. A live mutation guard blocks new acquisitions.
- `release(paste_id, owner_id)` returns `NotHeld` if the owner holds no lock for that paste.
- `begin_mutation(paste_ids, owner_id)` reserves paste IDs for a write. The optional owner can retain its edit hold during a local GUI write. Other owners and in-flight mutations still block it.

## Write order

The [API paste handlers](../../crates/localpaste_server/src/handlers/paste.rs) take a mutation guard before update, delete, restore or hard reset. Folder-scoped writes take the folder transaction lock before reserving paste IDs. Both guards remain live through commit.

The API and GUI share [`update_paste_guarded`](../../crates/localpaste_server/src/locks.rs). Omitting `folder_id` preserves the assignment and requires only the paste reservation. A blank string moves the paste to Unfiled. A nonblank ID selects a destination. [`PasteDb::update`](../../crates/localpaste_core/src/db/paste/mod.rs) checks the destination on a move and commits the edit and folder counts together. A rejected move leaves the content and history unchanged.

The [API handler](../../crates/localpaste_server/src/handlers/folder.rs) and [GUI worker](../../crates/localpaste_gui/src/backend/worker/folder.rs) both call `delete_folder_with_paste_locks`. The [folder operation](../../crates/localpaste_core/src/folder_ops.rs) collects paste IDs throughout the subtree under the folder lock. The lock manager reserves the whole batch before deletion. One transaction moves those pastes to Unfiled without changing their edit times and deletes the folder tree. If a paste cannot be decoded, LocalPaste uses its last indexed assignment to determine whether it is outside the affected tree. If the assignment is unknown or the paste needs to be moved, the operation stops with an error and leaves the folder tree intact.

## GUI ownership

Each [GUI instance](../../crates/localpaste_gui/src/app/mod.rs) uses one owner ID. It acquires the lock on selection and releases it on deselection or drop. [Selection reads](../../crates/localpaste_gui/src/app/state_ops/selection.rs) carry the current editor epoch, so the GUI discards earlier replies even when the user returns to the same paste.

## Error surface contract

An API write returns `423 Locked` if an editor holds the paste or another mutation is in progress. For an edit lock, switch to another paste in the GUI before retrying. For an in-flight mutation, wait for it to finish and retry. Unexpected failures, including typed errors from poisoned locks, become storage or internal errors. See `map_mutation_lock_error` in [`locks.rs`](../../crates/localpaste_server/src/locks.rs).

## Regression coverage

- [Lock manager unit tests](../../crates/localpaste_server/src/locks.rs)
- [API integration tests](../../crates/localpaste_server/tests/api_integration.rs)
- [GUI backend tests](../../crates/localpaste_gui/tests/headless_workflows.rs)
