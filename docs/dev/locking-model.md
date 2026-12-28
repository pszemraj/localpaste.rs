# Locking Model

## Scope

- The [process-wide filesystem lock](../../crates/localpaste_core/src/db/lock.rs) enforces [database ownership](../storage.md#operational-expectations).
- In-memory edit locks protect individual pastes open in the GUI from API and bulk folder mutations.

## Paste edit lock semantics

The [`PasteLockManager`](../../crates/localpaste_server/src/locks.rs) identifies owners by `LockOwnerId`. A paste can have multiple owners and remains locked until all owners release it.

- `acquire(paste_id, owner_id)` is idempotent for the same owner and paste. A live mutation guard blocks new acquisitions.
- `release(paste_id, owner_id)` returns `NotHeld` if the owner holds no lock for that paste.
- `begin_mutation(paste_ids, owner_id)` reserves paste IDs for a write. The optional owner can retain its edit hold during a local GUI write. Other owners and in-flight mutations still block it.

## Handler/Worker enforcement

The [API paste handlers](../../crates/localpaste_server/src/handlers/paste.rs) take a [mutation guard](../../crates/localpaste_server/src/locks.rs) before update, delete, restore or hard reset. Folder-scoped writes take the folder transaction lock before reserving paste IDs.

The [API handler](../../crates/localpaste_server/src/handlers/folder.rs) and [GUI worker](../../crates/localpaste_gui/src/backend/worker/folder.rs) share the [folder deletion operation](../../crates/localpaste_core/src/folder_ops.rs). It computes affected descendant paste IDs under the folder lock and reserves them as a batch. One transaction moves those pastes to Unfiled and deletes the folder tree.

## GUI ownership

Each [GUI instance](../../crates/localpaste_gui/src/app/mod.rs) uses one owner ID. It acquires the lock on selection and releases it on deselection or drop. [Selection reads](../../crates/localpaste_gui/src/app/state_ops/selection.rs) carry the current editor epoch, so the GUI discards earlier replies even when the user returns to the same paste.

## Error surface contract

An API write blocked by an edit lock returns `423 Locked`. Switch to another paste in the GUI to release the lock before retrying. Unexpected failures, including typed errors from poisoned locks, become storage or internal errors. See `map_mutation_lock_error` in [`locks.rs`](../../crates/localpaste_server/src/locks.rs).

## Regression coverage

- [Lock manager unit tests](../../crates/localpaste_server/src/locks.rs)
- [API integration tests](../../crates/localpaste_server/tests/api_integration.rs)
- [GUI backend tests](../../crates/localpaste_gui/tests/headless_workflows.rs)
