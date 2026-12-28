# Locking Model

## Scope

- The process-wide filesystem lock enforces [database ownership](../storage.md#operational-expectations). [Implementation](../../crates/localpaste_core/src/db/lock.rs)
- In-memory edit locks protect individual pastes open in the GUI from API and bulk folder mutations.

## Paste Edit Lock Semantics

The `PasteLockManager` identifies owners by `LockOwnerId`. A paste can have multiple owners and remains locked until all owners release it. [Implementation](../../crates/localpaste_server/src/locks.rs)

- `acquire(paste_id, owner_id)` is idempotent for the same owner and paste. A live mutation guard blocks new acquisitions.
- `release(paste_id, owner_id)` returns `NotHeld` if the owner holds no lock for that paste.
- `begin_mutation(paste_id)` and `begin_batch_mutation(paste_ids)` reserve paste IDs for a write. They fail if an owner holds any target.
- `begin_mutation_ignoring_owner(paste_id, owner_id)` permits a local GUI write while retaining the caller's own edit hold. Other owners and in-flight mutations still block it.

## Handler/Worker Enforcement

API update, delete, restore and hard reset take a mutation guard before writing. Folder-scoped API and GUI writes acquire the folder transaction lock before reserving paste IDs. [Paste handlers](../../crates/localpaste_server/src/handlers/paste.rs) and [shared guard helpers](../../crates/localpaste_server/src/locks.rs)

Folder deletion computes affected descendant paste IDs under the folder transaction lock and reserves them as a batch before moving or deleting rows. [Core operation](../../crates/localpaste_core/src/folder_ops.rs), [API handler](../../crates/localpaste_server/src/handlers/folder.rs) and [GUI worker](../../crates/localpaste_gui/src/backend/worker/folder.rs)

## GUI Ownership

Each GUI instance uses one lock owner ID. It acquires the lock on selection and releases it on deselection or drop. Selection reads carry the current editor epoch, so the GUI discards earlier replies even when the user returns to the same paste. [App state](../../crates/localpaste_gui/src/app/mod.rs) and [selection handling](../../crates/localpaste_gui/src/app/state_ops/selection.rs)

## Error Surface Contract

API conflicts return `423 Locked`. Unexpected failures, including typed errors from poisoned locks, become storage or internal errors. See `map_paste_mutation_lock_error` and `map_folder_delete_lock_error` in [`locks.rs`](../../crates/localpaste_server/src/locks.rs).

## Regression Coverage

- [Lock manager unit tests](../../crates/localpaste_server/src/locks.rs)
- [API integration tests](../../crates/localpaste_server/tests/api_integration.rs)
- [GUI backend tests](../../crates/localpaste_gui/tests/headless_workflows.rs)
