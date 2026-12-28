//! In-memory paste edit locks shared between GUI and API handlers.

use crate::AppError;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::{Mutex, MutexGuard};

/// Stable owner id used to scope edit locks to a specific client/session.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LockOwnerId(String);

impl LockOwnerId {
    /// Construct an owner id from a caller-provided identifier.
    ///
    /// # Returns
    /// A new [`LockOwnerId`] wrapping the provided identifier.
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    /// Return this owner id as a string slice.
    ///
    /// # Returns
    /// The underlying owner id as `&str`.
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl fmt::Display for LockOwnerId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Lock-manager runtime errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PasteLockError {
    /// A paste is currently held by one or more owners.
    Held { paste_id: String },
    /// A paste is currently under an active mutation guard.
    Mutating { paste_id: String },
    /// Release attempted by an owner that does not hold the paste.
    NotHeld {
        paste_id: String,
        owner_id: LockOwnerId,
    },
    /// Internal mutex state is poisoned.
    Poisoned,
}

impl fmt::Display for PasteLockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Held { paste_id } => write!(f, "paste '{paste_id}' is currently locked"),
            Self::Mutating { paste_id } => {
                write!(f, "paste '{paste_id}' is currently being mutated")
            }
            Self::NotHeld { paste_id, owner_id } => write!(
                f,
                "owner '{owner_id}' does not hold lock for paste '{paste_id}'"
            ),
            Self::Poisoned => write!(f, "paste lock manager state is poisoned"),
        }
    }
}

impl std::error::Error for PasteLockError {}

enum MutationContext {
    Paste(&'static str),
    FolderDelete,
}

fn map_mutation_lock_error(err: PasteLockError, context: MutationContext) -> AppError {
    match err {
        PasteLockError::Held { paste_id } => AppError::Locked(match context {
            MutationContext::Paste(message) => {
                format!("{message} (paste '{paste_id}' is held by another editor.)")
            }
            MutationContext::FolderDelete => {
                format!("Folder delete would migrate locked paste '{paste_id}'; close it first.")
            }
        }),
        PasteLockError::Mutating { paste_id } => AppError::Locked(match context {
            MutationContext::Paste(message) => {
                format!("{message} (paste '{paste_id}' has an in-flight mutation.)")
            }
            MutationContext::FolderDelete => format!(
                "Folder delete would migrate locked paste '{paste_id}' during an in-flight mutation; retry shortly."
            ),
        }),
        PasteLockError::Poisoned => {
            AppError::StorageMessage("Paste lock manager is unavailable.".to_string())
        }
        PasteLockError::NotHeld { .. } => {
            AppError::StorageMessage(format!("Unexpected paste lock state: {err}"))
        }
    }
}

/// Delete a folder tree after reserving the affected paste IDs for migration.
///
/// # Arguments
/// - `db`: Database containing the folder tree.
/// - `locks`: Edit locks shared by the GUI and server.
/// - `root_id`: Folder at the root of the subtree to delete.
///
/// # Returns
/// Deleted folder IDs in execution order.
///
/// # Errors
/// Returns an error on lock conflicts or failure to migrate and delete the tree.
pub fn delete_folder_with_paste_locks(
    db: &crate::Database,
    locks: &PasteLockManager,
    root_id: &str,
) -> Result<Vec<String>, AppError> {
    localpaste_core::folder_ops::delete_folder_tree_and_migrate_guarded(db, root_id, |ids| {
        locks
            .begin_mutation(ids.iter().map(String::as_str), None)
            .map_err(|err| map_mutation_lock_error(err, MutationContext::FolderDelete))
    })
}

/// Acquire a mutation guard with optional owner-aware lock checks.
/// # Arguments
/// `locks`, `paste_id`, `locked_message`, and optional `owner_id`.
/// # Returns
/// Active mutation guard for `paste_id`.
/// # Errors
/// Returns a mapped [`AppError`] when guard acquisition fails.
pub fn acquire_paste_mutation_guard<'a>(
    locks: &'a PasteLockManager,
    paste_id: &str,
    locked_message: &'static str,
    owner_id: Option<&LockOwnerId>,
) -> Result<PasteMutationGuard<'a>, AppError> {
    locks
        .begin_mutation([paste_id], owner_id)
        .map_err(|err| map_mutation_lock_error(err, MutationContext::Paste(locked_message)))
}

/// Acquire `(folder_guard, mutation_guard)` for folder-scoped paste mutations.
/// # Arguments
/// `db`, `locks`, `paste_id`, `locked_message`, and optional `owner_id`.
/// # Returns
/// Tuple containing folder and mutation guards for the same critical section.
/// # Errors
/// Returns an [`AppError`] when either guard cannot be acquired.
pub fn acquire_folder_scoped_mutation_guards<'db, 'locks>(
    db: &'db crate::Database,
    locks: &'locks PasteLockManager,
    paste_id: &str,
    locked_message: &'static str,
    owner_id: Option<&LockOwnerId>,
) -> Result<(crate::db::FolderTxnGuard<'db>, PasteMutationGuard<'locks>), AppError> {
    let folder_guard = crate::db::TransactionOps::acquire_folder_txn_guard(db)?;
    let mutation_guard = acquire_paste_mutation_guard(locks, paste_id, locked_message, owner_id)?;
    Ok((folder_guard, mutation_guard))
}

/// Apply a paste patch under the required edit and folder locks.
///
/// A supplied folder field moves the paste. Whitespace clears the assignment.
///
/// # Arguments
/// - `db`: Database containing the paste.
/// - `locks`: Shared edit lock manager.
/// - `paste_id`: Paste to update.
/// - `update`: Requested changes to its content or metadata.
/// - `owner_id`: GUI owner allowed to retain its edit lock, if any.
///
/// # Returns
/// The updated paste, or `None` when the paste does not exist.
///
/// # Errors
/// Returns an error on lock conflict, invalid folder assignment, or storage failure.
pub fn update_paste_guarded(
    db: &crate::Database,
    locks: &PasteLockManager,
    paste_id: &str,
    mut update: crate::models::paste::UpdatePasteRequest,
    owner_id: Option<&LockOwnerId>,
) -> Result<Option<crate::models::paste::Paste>, AppError> {
    const LOCKED: &str = "Paste is currently open for editing.";
    if let Some(folder) = update.folder_id.take() {
        let folder = folder.trim();
        let destination = (!folder.is_empty()).then_some(folder);
        let (folder_guard, _mutation_guard) =
            acquire_folder_scoped_mutation_guards(db, locks, paste_id, LOCKED, owner_id)?;
        crate::db::TransactionOps::move_paste_between_folders_locked(
            db,
            &folder_guard,
            paste_id,
            destination,
            update,
        )
        .map_err(|err| {
            localpaste_core::folder_ops::map_missing_folder_for_optional_request(
                err,
                destination,
                "Folder",
            )
        })
    } else {
        let _mutation_guard = acquire_paste_mutation_guard(locks, paste_id, LOCKED, owner_id)?;
        db.pastes.update(paste_id, update)
    }
}

#[derive(Default)]
struct LockState {
    holders_by_paste: HashMap<String, HashSet<LockOwnerId>>,
    mutating_pastes: HashSet<String>,
}

/// Tracks lock holders and in-flight mutation guards for paste ids.
#[derive(Default)]
pub struct PasteLockManager {
    inner: Mutex<LockState>,
}

/// Guard marking one or more paste ids as under mutation.
///
/// While this guard is alive, lock acquisition on the guarded ids is rejected.
pub struct PasteMutationGuard<'a> {
    manager: &'a PasteLockManager,
    paste_ids: Vec<String>,
}

impl Drop for PasteMutationGuard<'_> {
    fn drop(&mut self) {
        match self.manager.inner.lock() {
            Ok(mut state) => {
                for paste_id in &self.paste_ids {
                    state.mutating_pastes.remove(paste_id);
                }
            }
            Err(_) => {
                tracing::error!(
                    "Failed to clear mutation guard for {:?}: lock manager poisoned",
                    self.paste_ids
                );
            }
        }
    }
}

impl PasteLockManager {
    fn state(&self) -> Result<MutexGuard<'_, LockState>, PasteLockError> {
        self.inner.lock().map_err(|_| PasteLockError::Poisoned)
    }

    /// Acquire an edit lock for `paste_id` on behalf of `owner_id`.
    ///
    /// Acquisition is idempotent for the same owner and paste.
    ///
    /// # Arguments
    /// - `paste_id`: Target paste id to lock.
    /// - `owner_id`: Caller/session owner id.
    ///
    /// # Returns
    /// `Ok(())` when the lock is acquired (or already held by `owner_id`).
    ///
    /// # Errors
    /// Returns [`PasteLockError::Mutating`] when `paste_id` is currently under
    /// mutation, or [`PasteLockError::Poisoned`] when lock state is poisoned.
    pub fn acquire(&self, paste_id: &str, owner_id: &LockOwnerId) -> Result<(), PasteLockError> {
        let mut state = self.state()?;
        if state.mutating_pastes.contains(paste_id) {
            return Err(PasteLockError::Mutating {
                paste_id: paste_id.to_string(),
            });
        }
        state
            .holders_by_paste
            .entry(paste_id.to_string())
            .or_default()
            .insert(owner_id.clone());
        Ok(())
    }

    /// Release an edit lock for `paste_id` held by `owner_id`.
    ///
    /// # Arguments
    /// - `paste_id`: Target paste id to unlock.
    /// - `owner_id`: Caller/session owner id.
    ///
    /// # Returns
    /// `Ok(())` when the owner lock is released.
    ///
    /// # Errors
    /// Returns [`PasteLockError::NotHeld`] when `owner_id` does not currently
    /// hold `paste_id`, or [`PasteLockError::Poisoned`] when lock state is
    /// poisoned.
    pub fn release(&self, paste_id: &str, owner_id: &LockOwnerId) -> Result<(), PasteLockError> {
        let mut state = self.state()?;
        let Some(holders) = state.holders_by_paste.get_mut(paste_id) else {
            return Err(PasteLockError::NotHeld {
                paste_id: paste_id.to_string(),
                owner_id: owner_id.clone(),
            });
        };
        if !holders.remove(owner_id) {
            return Err(PasteLockError::NotHeld {
                paste_id: paste_id.to_string(),
                owner_id: owner_id.clone(),
            });
        }
        if holders.is_empty() {
            state.holders_by_paste.remove(paste_id);
        }
        Ok(())
    }

    /// Check whether a paste is currently held by one or more owners.
    ///
    /// # Returns
    /// `Ok(true)` when at least one owner currently holds `paste_id`.
    ///
    /// # Errors
    /// Returns [`PasteLockError::Poisoned`] when lock state is poisoned.
    pub fn is_locked(&self, paste_id: &str) -> Result<bool, PasteLockError> {
        let state = self.state()?;
        Ok(state
            .holders_by_paste
            .get(paste_id)
            .map(|holders| !holders.is_empty())
            .unwrap_or(false))
    }

    /// Reserve paste IDs for a mutation, with an optional owner exemption.
    ///
    /// # Arguments
    /// - `paste_ids`: Paste IDs to reserve atomically.
    /// - `owner_id`: Edit owner allowed to hold any of the target pastes.
    ///
    /// # Returns
    /// A guard that blocks new edit holds and mutations on every target.
    ///
    /// # Errors
    /// Returns an error if any target is already mutating, held by an owner
    /// other than the permitted owner, or the lock manager is unavailable.
    pub fn begin_mutation<'a, 'id>(
        &'a self,
        paste_ids: impl IntoIterator<Item = &'id str>,
        owner_id: Option<&LockOwnerId>,
    ) -> Result<PasteMutationGuard<'a>, PasteLockError> {
        let mut seen = HashSet::new();
        let deduped_ids: Vec<&str> = paste_ids
            .into_iter()
            .filter(|id| seen.insert(*id))
            .collect();
        let mut state = self.state()?;
        for paste_id in &deduped_ids {
            if state.mutating_pastes.contains(*paste_id) {
                return Err(PasteLockError::Mutating {
                    paste_id: paste_id.to_string(),
                });
            }
            if state
                .holders_by_paste
                .get(*paste_id)
                .is_some_and(|holders| holders.iter().any(|holder| Some(holder) != owner_id))
            {
                return Err(PasteLockError::Held {
                    paste_id: paste_id.to_string(),
                });
            }
        }
        let paste_ids: Vec<String> = deduped_ids.into_iter().map(str::to_owned).collect();
        state.mutating_pastes.extend(paste_ids.iter().cloned());
        Ok(PasteMutationGuard {
            manager: self,
            paste_ids,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        map_mutation_lock_error, LockOwnerId, MutationContext, PasteLockError, PasteLockManager,
    };
    use crate::AppError;
    use std::sync::Arc;
    use std::thread;

    fn owner(id: &str) -> LockOwnerId {
        LockOwnerId::new(id.to_string())
    }

    #[test]
    fn two_owner_lock_lifecycle_requires_each_owner_to_release() {
        let locks = PasteLockManager::default();
        let owner_a = owner("owner-a");
        let owner_b = owner("owner-b");

        locks.acquire("alpha", &owner_a).expect("owner-a acquires");
        locks.acquire("alpha", &owner_b).expect("owner-b acquires");
        assert!(locks.is_locked("alpha").expect("is_locked"));

        locks.release("alpha", &owner_a).expect("owner-a releases");
        assert!(
            locks.is_locked("alpha").expect("is_locked"),
            "lock should remain while owner-b still holds it"
        );

        locks.release("alpha", &owner_b).expect("owner-b releases");
        assert!(
            !locks.is_locked("alpha").expect("is_locked"),
            "lock should clear after all owners release"
        );
    }

    #[test]
    fn acquire_is_idempotent_for_same_owner() {
        let locks = PasteLockManager::default();
        let owner_a = owner("owner-a");
        locks.acquire("alpha", &owner_a).expect("first acquire");
        locks
            .acquire("alpha", &owner_a)
            .expect("idempotent acquire should succeed");
        assert!(locks.is_locked("alpha").expect("is_locked"));
        locks.release("alpha", &owner_a).expect("release");
        assert!(
            !locks.is_locked("alpha").expect("is_locked"),
            "single release should clear idempotent duplicate acquire"
        );
    }

    #[test]
    fn release_with_non_holder_owner_returns_typed_error() {
        let locks = PasteLockManager::default();
        let owner_a = owner("owner-a");
        let owner_b = owner("owner-b");
        locks.acquire("alpha", &owner_a).expect("owner-a acquires");

        let err = locks
            .release("alpha", &owner_b)
            .expect_err("owner-b should not be able to release owner-a lock");
        assert!(matches!(err, PasteLockError::NotHeld { .. }));
        assert!(locks.is_locked("alpha").expect("is_locked"));
    }

    #[test]
    fn mutation_guards_block_only_guarded_ids_for_single_and_batch_paths() {
        for (ids, unguarded) in [(&["alpha"][..], "beta"), (&["alpha", "beta"][..], "gamma")] {
            let locks = PasteLockManager::default();
            let owner_a = owner("owner-a");
            let _guard = locks
                .begin_mutation(ids.iter().copied(), None)
                .expect("begin mutation");
            for id in ids {
                let blocked = locks
                    .acquire(id, &owner_a)
                    .expect_err("guarded id should reject acquire");
                assert!(matches!(blocked, PasteLockError::Mutating { .. }));
            }
            locks
                .acquire(unguarded, &owner_a)
                .expect("unguarded ids should remain acquirable");
            assert!(locks.is_locked(unguarded).expect("is_locked"));
        }
    }

    #[test]
    fn begin_mutation_allows_matching_holder() {
        let locks = PasteLockManager::default();
        let owner_a = owner("owner-a");
        locks.acquire("alpha", &owner_a).expect("owner-a acquires");

        let guard = locks
            .begin_mutation(["alpha"], Some(&owner_a))
            .expect("matching owner hold should be allowed");
        let blocked = locks
            .acquire("alpha", &owner_a)
            .expect_err("guarded id should reject acquire while mutating");
        assert!(matches!(blocked, PasteLockError::Mutating { .. }));
        drop(guard);

        assert!(
            locks.is_locked("alpha").expect("is_locked"),
            "original owner hold should remain after mutation guard drop"
        );
        locks.release("alpha", &owner_a).expect("release lock");
    }

    #[test]
    fn begin_mutation_rejects_foreign_or_shared_holders() {
        let locks = PasteLockManager::default();
        let owner_a = owner("owner-a");
        let owner_b = owner("owner-b");

        locks.acquire("alpha", &owner_a).expect("owner-a acquires");
        let foreign_err = match locks.begin_mutation(["alpha"], Some(&owner_b)) {
            Ok(_) => panic!("foreign owner hold should block mutation"),
            Err(err) => err,
        };
        assert!(matches!(foreign_err, PasteLockError::Held { .. }));

        locks
            .acquire("alpha", &owner_b)
            .expect("owner-b also acquires");
        let shared_err = match locks.begin_mutation(["alpha"], Some(&owner_a)) {
            Ok(_) => panic!("shared holders should block mutation"),
            Err(err) => err,
        };
        assert!(matches!(shared_err, PasteLockError::Held { .. }));
    }

    #[test]
    fn methods_return_poisoned_error_instead_of_panicking() {
        let locks = Arc::new(PasteLockManager::default());
        let poison_target = Arc::clone(&locks);
        let _ = thread::spawn(move || {
            let _guard = poison_target.inner.lock().expect("inner lock");
            panic!("poison lock manager");
        })
        .join();

        let owner_a = owner("owner-a");
        assert!(matches!(
            locks.acquire("alpha", &owner_a),
            Err(PasteLockError::Poisoned)
        ));
        assert!(matches!(
            locks.release("alpha", &owner_a),
            Err(PasteLockError::Poisoned)
        ));
        assert!(matches!(
            locks.is_locked("alpha"),
            Err(PasteLockError::Poisoned)
        ));
        assert!(matches!(
            locks.begin_mutation(["alpha"], None),
            Err(PasteLockError::Poisoned)
        ));
    }

    #[test]
    fn mapped_mutation_lock_errors_include_paste_context() {
        let held = map_mutation_lock_error(
            PasteLockError::Held {
                paste_id: "alpha".to_string(),
            },
            MutationContext::Paste("Paste is currently open for editing."),
        );
        match held {
            AppError::Locked(message) => {
                assert!(message.contains("open for editing"));
                assert!(message.contains("alpha"));
            }
            other => panic!("expected locked error, got {:?}", other),
        }

        let mutating = map_mutation_lock_error(
            PasteLockError::Mutating {
                paste_id: "beta".to_string(),
            },
            MutationContext::Paste("Paste is currently open for editing."),
        );
        match mutating {
            AppError::Locked(message) => {
                assert!(message.contains("open for editing"));
                assert!(message.contains("beta"));
                assert!(message.contains("in-flight mutation"));
            }
            other => panic!("expected locked error, got {:?}", other),
        }
    }

    #[test]
    fn mapped_folder_delete_mutating_error_is_actionable() {
        let err = map_mutation_lock_error(
            PasteLockError::Mutating {
                paste_id: "foldered".to_string(),
            },
            MutationContext::FolderDelete,
        );
        match err {
            AppError::Locked(message) => {
                assert!(message.contains("locked paste"));
                assert!(message.contains("retry shortly"));
                assert!(message.contains("foldered"));
            }
            other => panic!("expected locked error, got {:?}", other),
        }
    }
}
