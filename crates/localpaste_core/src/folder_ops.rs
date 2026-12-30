//! Shared folder tree operations used by API handlers and GUI backend workers.

use crate::{
    db::TransactionOps,
    models::{folder::Folder, paste::UpdatePasteRequest},
    AppError, Database,
};
use redb::ReadableTable;
use std::collections::{HashMap, HashSet};

/// Map a missing-folder `NotFound` into a caller-facing validation message.
///
/// # Arguments
/// - `err`: Source error from folder validation logic.
/// - `folder_id`: Folder id that was requested.
/// - `label`: Resource label used in the final user-facing message.
///
/// # Returns
/// `BadRequest` for missing folders, otherwise the original error.
pub fn map_missing_folder_for_request(err: AppError, folder_id: &str, label: &str) -> AppError {
    match err {
        AppError::NotFound => {
            AppError::BadRequest(format!("{} with id '{}' does not exist", label, folder_id))
        }
        other => other,
    }
}

/// Map an optional missing-folder context into caller-facing validation errors.
///
/// # Arguments
/// - `err`: Source error from folder validation logic.
/// - `folder_id`: Optional folder id that was requested.
/// - `label`: Resource label used in the final user-facing message.
///
/// # Returns
/// `BadRequest` when `folder_id` is present and `err` is `NotFound`,
/// otherwise the original error.
pub fn map_missing_folder_for_optional_request(
    err: AppError,
    folder_id: Option<&str>,
    label: &str,
) -> AppError {
    match folder_id {
        Some(folder_id) => map_missing_folder_for_request(err, folder_id, label),
        None => err,
    }
}

/// Create or update a folder while holding the folder transaction lock.
///
/// # Arguments
/// - `db`: Open database handle.
/// - `id`: Folder to update, or `None` to create a new folder.
/// - `name`: Folder display name.
/// - `parent_id`: An empty parent clears the assignment. On update, omission preserves it.
///
/// # Returns
/// The saved folder.
///
/// # Errors
/// Returns an error for an invalid parent, a missing update target, or a storage failure.
pub fn save_folder(
    db: &Database,
    id: Option<&str>,
    name: String,
    parent_id: Option<String>,
) -> Result<Folder, AppError> {
    use crate::db::folder::read_assignable_folder;
    use crate::db::tables::{FOLDERS, FOLDERS_DELETING};

    let _folder_guard = TransactionOps::acquire_folder_txn_guard(db)?;
    let parent_id = parent_id.map(|value| value.trim().to_owned());
    if let Some(parent) = parent_id.as_deref().filter(|value| !value.is_empty()) {
        if id == Some(parent) {
            return Err(AppError::BadRequest(
                "Folder cannot be its own parent".into(),
            ));
        }
        {
            let txn = db.db.begin_read()?;
            let folders = txn.open_table(FOLDERS)?;
            let deleting = txn.open_table(FOLDERS_DELETING)?;
            read_assignable_folder(&folders, &deleting, parent)
                .map_err(|err| map_missing_folder_for_request(err, parent, "Parent folder"))?;
        }
        if let Some(id) = id {
            let folders = db.folders.list()?;
            if introduces_cycle(&folder_parents(&folders), id, parent) {
                return Err(AppError::BadRequest(
                    "Updating folder would create cycle".into(),
                ));
            }
        }
    }
    if let Some(id) = id {
        return db
            .folders
            .update(id, name, parent_id)?
            .ok_or(AppError::NotFound);
    }
    let folder = Folder::with_parent(name, parent_id.filter(|value| !value.is_empty()));
    db.folders.create(&folder)?;
    Ok(folder)
}

fn folder_parents(folders: &[Folder]) -> HashMap<&str, Option<&str>> {
    folders
        .iter()
        .map(|folder| (folder.id.as_str(), folder.parent_id.as_deref()))
        .collect()
}

fn introduces_cycle(
    parent_map: &HashMap<&str, Option<&str>>,
    folder_id: &str,
    new_parent_id: &str,
) -> bool {
    let mut current = Some(new_parent_id);
    let mut visited = HashSet::new();

    while let Some(curr) = current {
        if !visited.insert(curr) || curr == folder_id {
            return true;
        }
        current = parent_map.get(curr).copied().flatten();
    }

    false
}

/// Collect descendants (including `root_id`) in child-first delete order.
///
/// # Arguments
/// - `folders`: Full folder list.
/// - `root_id`: Root folder id to delete.
///
/// # Returns
/// Folder ids ordered so children are deleted before parents.
pub fn folder_delete_order(folders: &[Folder], root_id: &str) -> Vec<String> {
    let mut to_visit = vec![root_id.to_string()];
    let mut discovered = Vec::new();
    let mut visited = HashSet::new();

    while let Some(current) = to_visit.pop() {
        if !visited.insert(current.clone()) {
            continue;
        }
        discovered.push(current.clone());
        for child in folders
            .iter()
            .filter(|f| f.parent_id.as_deref() == Some(current.as_str()))
        {
            to_visit.push(child.id.clone());
        }
    }

    discovered.reverse();
    discovered
}

/// Deletes a folder tree and migrates all affected pastes to unfiled.
///
/// # Arguments
/// - `db`: Open database handle.
/// - `root_id`: Root folder id to delete.
///
/// # Returns
/// Deleted folder ids in execution order (children first, root last).
///
/// # Errors
/// Returns [`AppError::NotFound`] when `root_id` does not exist, or storage
/// errors when folder/paste mutations fail.
pub fn delete_folder_tree_and_migrate(
    db: &Database,
    root_id: &str,
) -> Result<Vec<String>, AppError> {
    delete_folder_tree_and_migrate_guarded(db, root_id, |_| Ok(()))
}

/// Deletes a folder tree while holding an external guard for affected paste ids.
///
/// # Arguments
/// - `db`: Open database handle.
/// - `root_id`: Root folder id to delete.
/// - `acquire_guard`: Callback that receives affected paste ids and returns a guard.
///
/// # Returns
/// Deleted folder ids in execution order (children first, root last).
///
/// # Errors
/// Returns [`AppError::NotFound`] when `root_id` does not exist, or any error
/// produced by `acquire_guard` / storage mutations.
pub fn delete_folder_tree_and_migrate_guarded<G, F>(
    db: &Database,
    root_id: &str,
    acquire_guard: F,
) -> Result<Vec<String>, AppError>
where
    F: FnOnce(&[String]) -> Result<G, AppError>,
{
    use crate::db::paste::{deserialize_paste, reverse_timestamp_key, write_paste_rows};
    use crate::db::tables::{FOLDERS, FOLDERS_DELETING, PASTES};

    let _folder_guard = TransactionOps::acquire_folder_txn_guard(db)?;
    let folders = db.folders.list()?;
    if !folders.iter().any(|f| f.id == root_id) {
        return Err(AppError::NotFound);
    }
    let delete_order = folder_delete_order(&folders, root_id);
    let delete_set: HashSet<&str> = delete_order.iter().map(|id| id.as_str()).collect();
    let mut affected_paste_ids = Vec::new();
    db.pastes
        .scan_canonical_paste_folders(true, |id, folder_id| {
            if folder_id.is_some_and(|folder_id| delete_set.contains(folder_id)) {
                affected_paste_ids.push(id.to_owned());
            }
            Ok(())
        })?;
    let _external_guard = acquire_guard(&affected_paste_ids)?;
    let write_txn = db.db.begin_write()?;
    {
        let mut pastes = write_txn.open_table(PASTES)?;
        let mut folders = write_txn.open_table(FOLDERS)?;
        let mut deleting = write_txn.open_table(FOLDERS_DELETING)?;

        for folder_id in &delete_order {
            deleting.insert(folder_id.as_str(), ())?;
        }

        for paste_id in affected_paste_ids {
            let Some(paste_guard) = pastes.get(paste_id.as_str())? else {
                continue;
            };
            let mut paste = deserialize_paste(paste_guard.value())?;
            let old_recency_key = reverse_timestamp_key(paste.updated_at);
            drop(paste_guard);

            paste.folder_id = None;
            write_paste_rows(
                &write_txn,
                &mut pastes,
                &paste_id,
                Some(old_recency_key),
                Some(&paste),
            )?;
        }

        for folder_id in &delete_order {
            let _ = folders.remove(folder_id.as_str())?;
            let _ = deleting.remove(folder_id.as_str())?;
        }
    }

    write_txn.commit()?;
    Ok(delete_order)
}

fn count_folder_assignments<'a>(
    db: &Database,
    folders: &'a [Folder],
    mut on_orphan: impl FnMut(&str, &str) -> Result<(), AppError>,
) -> Result<HashMap<&'a str, usize>, AppError> {
    let mut counts = folders
        .iter()
        .map(|folder| (folder.id.as_str(), 0))
        .collect::<HashMap<_, _>>();
    db.pastes
        .scan_canonical_paste_folders(false, |id, folder_id| {
            if let Some(folder_id) = folder_id {
                if let Some(count) = counts.get_mut(folder_id) {
                    *count += 1;
                } else {
                    on_orphan(id, folder_id)?;
                }
            }
            Ok(())
        })?;
    Ok(counts)
}

/// Verify that canonical folder assignments and stored counts agree.
///
/// # Returns
/// `Ok(())` when every assigned folder exists and its count is exact.
///
/// # Errors
/// Returns an error for a dangling assignment, a count mismatch, or storage failure.
pub fn verify_folder_paste_counts(db: &Database) -> Result<(), AppError> {
    let _folder_guard = TransactionOps::acquire_folder_txn_guard(db)?;
    let folders = db.folders.list()?;
    let counts = count_folder_assignments(db, &folders, |paste_id, folder_id| {
        Err(AppError::StorageMessage(format!(
            "paste {paste_id} references missing folder {folder_id}"
        )))
    })?;
    for folder in &folders {
        let expected = counts.get(folder.id.as_str()).copied().unwrap_or_default();
        if folder.paste_count != expected {
            return Err(AppError::StorageMessage(format!(
                "folder {} count drift: expected {}, got {}",
                folder.id, expected, folder.paste_count
            )));
        }
    }
    Ok(())
}

/// Reconcile folder invariants from canonical paste rows.
///
/// # Returns
/// `Ok(())` when parent references, orphan folder references, and exact counts
/// are repaired.
///
/// # Errors
/// Returns storage and serialization errors when reconciliation cannot complete.
pub fn reconcile_folder_invariants(db: &Database) -> Result<(), AppError> {
    let folder_guard = TransactionOps::acquire_folder_txn_guard(db)?;
    let folders = db.folders.list()?;
    let parents = folder_parents(&folders);
    for folder in &folders {
        if let Some(parent_id) = folder.parent_id.as_deref() {
            if !parents.contains_key(parent_id) || introduces_cycle(&parents, &folder.id, parent_id)
            {
                let _ = db
                    .folders
                    .update(&folder.id, folder.name.clone(), Some(String::new()))?;
            }
        }
    }

    let mut orphan_ids = Vec::new();
    let counts = count_folder_assignments(db, &folders, |paste_id, _| {
        orphan_ids.push(paste_id.to_owned());
        Ok(())
    })?;
    for paste_id in orphan_ids {
        let update = UpdatePasteRequest {
            content: None,
            name: None,
            language: None,
            language_is_manual: None,
            folder_id: Some(String::new()),
            tags: None,
        };
        let _ = db
            .pastes
            .update(&paste_id, update, Some((&folder_guard, None)))?;
    }
    for folder in &folders {
        db.folders.set_count(
            &folder.id,
            counts.get(folder.id.as_str()).copied().unwrap_or_default(),
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{db::tables::PASTES, db::TransactionOps, models::paste::Paste};
    use std::collections::HashSet;
    use std::sync::{Arc, Barrier};
    use std::thread;

    #[test]
    fn detects_folder_cycle() {
        let root = Folder::with_parent("root".to_string(), None);
        let child = Folder::with_parent("child".to_string(), Some(root.id.clone()));
        let leaf = Folder::with_parent("leaf".to_string(), Some(child.id.clone()));
        let folders = vec![root.clone(), child.clone(), leaf];

        assert!(introduces_cycle(
            &folder_parents(&folders),
            &root.id,
            &child.id
        ));
        assert!(!introduces_cycle(
            &folder_parents(&folders),
            &child.id,
            &root.id
        ));
    }

    #[test]
    fn delete_order_is_children_first() {
        let root = Folder::with_parent("root".to_string(), None);
        let child = Folder::with_parent("child".to_string(), Some(root.id.clone()));
        let leaf = Folder::with_parent("leaf".to_string(), Some(child.id.clone()));
        let order = folder_delete_order(&[root.clone(), child.clone(), leaf.clone()], &root.id);

        assert_eq!(order.len(), 3);
        assert_eq!(order.last(), Some(&root.id));
        assert!(order.contains(&child.id));
        assert!(order.contains(&leaf.id));
    }

    #[test]
    fn delete_tree_migrates_pastes() {
        let (db, _dir) = crate::test_support::setup_temp_db();

        let root = Folder::with_parent("root".to_string(), None);
        let child = Folder::with_parent("child".to_string(), Some(root.id.clone()));
        db.folders.create(&root).expect("create root");
        db.folders.create(&child).expect("create child");

        let mut paste = Paste::new("content".to_string(), "name".to_string());
        paste.updated_at -= chrono::Duration::days(30);
        paste.folder_id = Some(child.id.clone());
        TransactionOps::create_paste_with_folder(&db, &paste, &child.id).expect("create paste");

        let deleted = delete_folder_tree_and_migrate(&db, &root.id).expect("delete tree");
        assert_eq!(deleted.last(), Some(&root.id));

        let moved = db.pastes.get(&paste.id).expect("get").expect("exists");
        assert_eq!(moved.folder_id, None);
        assert_eq!(moved.updated_at, paste.updated_at);
        assert_eq!(
            db.pastes.list_meta(10, None).unwrap()[0].updated_at,
            paste.updated_at
        );
    }

    #[test]
    fn delete_tree_migrates_many_large_pastes() {
        let (db, _dir) = crate::test_support::setup_temp_db();

        let root = Folder::with_parent("root".to_string(), None);
        db.folders.create(&root).expect("create root");

        let large_content = "x".repeat(256 * 1024);
        let mut paste_ids = Vec::new();
        for idx in 0..24 {
            let mut paste = Paste::new(large_content.clone(), format!("large-{}", idx));
            paste.folder_id = Some(root.id.clone());
            paste_ids.push(paste.id.clone());
            TransactionOps::create_paste_with_folder(&db, &paste, &root.id).expect("create paste");
        }

        delete_folder_tree_and_migrate(&db, &root.id).expect("delete tree");

        for paste_id in paste_ids {
            let moved = db.pastes.get(&paste_id).expect("get").expect("exists");
            assert_eq!(moved.folder_id, None, "migrated paste should be unfiled");
        }
    }

    #[test]
    fn delete_tree_guarded_rejects_locked_descendant() {
        let (db, _dir) = crate::test_support::setup_temp_db();

        let root = Folder::with_parent("root".to_string(), None);
        db.folders.create(&root).expect("create root");

        let mut paste = Paste::new("content".to_string(), "name".to_string());
        paste.folder_id = Some(root.id.clone());
        let paste_id = paste.id.clone();
        let guarded_paste_id = paste_id.clone();
        TransactionOps::create_paste_with_folder(&db, &paste, &root.id).expect("create paste");

        let locked_ids = HashSet::from([paste.id.clone()]);
        let err = delete_folder_tree_and_migrate_guarded(&db, &root.id, |affected_paste_ids| {
            assert_eq!(
                affected_paste_ids,
                std::slice::from_ref(&guarded_paste_id),
                "guard should receive the exact affected paste ids"
            );
            if let Some(locked_id) = affected_paste_ids
                .iter()
                .find(|id| locked_ids.contains(id.as_str()))
            {
                return Err::<(), AppError>(AppError::Locked(format!(
                    "Folder delete would migrate locked paste '{}'; close it first.",
                    locked_id
                )));
            }
            Ok(())
        })
        .expect_err("locked descendant should block delete");
        assert!(matches!(err, AppError::Locked(_)));

        let current = db
            .pastes
            .get(&paste_id)
            .expect("lookup")
            .expect("paste should still exist");
        assert_eq!(current.folder_id.as_deref(), Some(root.id.as_str()));
        assert!(
            db.folders.get(&root.id).expect("folder lookup").is_some(),
            "folder should remain when guarded delete is rejected"
        );
    }

    #[test]
    fn delete_tree_rolls_back_if_migration_scan_fails() {
        let (db, _dir) = crate::test_support::setup_temp_db();

        let root = Folder::with_parent("root".to_string(), None);
        db.folders.create(&root).expect("create root");

        let mut paste = Paste::new("content".to_string(), "name".to_string());
        paste.folder_id = Some(root.id.clone());
        let paste_id = paste.id.clone();
        TransactionOps::create_paste_with_folder(&db, &paste, &root.id).expect("create paste");

        let write_txn = db.db.begin_write().expect("begin write");
        {
            let mut pastes = write_txn.open_table(PASTES).expect("open pastes");
            pastes
                .insert("corrupt-row", b"not-a-paste".as_slice())
                .expect("insert corrupt row");
        }
        write_txn.commit().expect("commit");

        let err = delete_folder_tree_and_migrate(&db, &root.id)
            .expect_err("corrupt migration scan should abort delete");
        assert!(matches!(err, AppError::Serialization(_)));

        let current = db
            .pastes
            .get(&paste_id)
            .expect("lookup")
            .expect("paste should still exist");
        assert_eq!(current.folder_id.as_deref(), Some(root.id.as_str()));
        assert!(
            db.folders.get(&root.id).expect("folder lookup").is_some(),
            "folder should remain when delete transaction aborts"
        );
        assert!(
            !db.folders
                .is_delete_marked(&root.id)
                .expect("marker lookup"),
            "delete markers must not leak on failed atomic delete"
        );

        let unrelated = Paste::new("outside tree".into(), "elsewhere".into());
        db.pastes.create(&unrelated).unwrap();
        let txn = db.db.begin_write().unwrap();
        {
            let mut pastes = txn.open_table(PASTES).unwrap();
            pastes.remove("corrupt-row").unwrap();
            pastes
                .insert(unrelated.id.as_str(), &b"invalid canonical bytes"[..])
                .unwrap();
        }
        txn.commit().unwrap();
        delete_folder_tree_and_migrate(&db, &root.id).unwrap();
        assert!(db.folders.get(&root.id).unwrap().is_none());
        assert!(db
            .pastes
            .get(&paste_id)
            .unwrap()
            .unwrap()
            .folder_id
            .is_none());
        assert!(db.pastes.get(&unrelated.id).is_err());
    }

    #[test]
    fn validate_parent_rejects_missing_and_marked_folders() {
        let (db, _dir) = crate::test_support::setup_temp_db();

        assert!(matches!(
            save_folder(&db, None, "child".into(), Some("missing-folder".into())),
            Err(AppError::BadRequest(ref message)) if message.contains("does not exist")
        ));

        let folder = Folder::new("root".to_string());
        let folder_id = folder.id.clone();
        db.folders.create(&folder).expect("create folder");
        db.folders.mark_deleting(&folder_id).expect("mark deleting");
        assert!(matches!(
            save_folder(&db, None, "child".into(), Some(folder_id)),
            Err(AppError::BadRequest(ref message)) if message.contains("is being deleted")
        ));
    }

    #[test]
    fn map_missing_folder_for_optional_request_preserves_missing_context() {
        let err =
            map_missing_folder_for_optional_request(AppError::NotFound, Some("folder-1"), "Folder");
        assert!(matches!(err, AppError::BadRequest(_)));

        let passthrough =
            map_missing_folder_for_optional_request(AppError::NotFound, None, "Folder");
        assert!(matches!(passthrough, AppError::NotFound));
    }

    #[test]
    fn delete_folder_tree_and_concurrent_move_preserve_no_orphan_and_counts() {
        let (db, _dir) = crate::test_support::setup_temp_db();

        let root = Folder::with_parent("root".to_string(), None);
        let child = Folder::with_parent("child".to_string(), Some(root.id.clone()));
        let target = Folder::with_parent("target".to_string(), None);
        db.folders.create(&root).expect("create root");
        db.folders.create(&child).expect("create child");
        db.folders.create(&target).expect("create target");

        let mut paste = Paste::new("content".to_string(), "name".to_string());
        paste.folder_id = Some(child.id.clone());
        let paste_id = paste.id.clone();
        TransactionOps::create_paste_with_folder(&db, &paste, &child.id).expect("create paste");

        let delete_db = db.share().expect("share db");
        let move_db = db.share().expect("share db");
        let barrier = Arc::new(Barrier::new(2));

        let delete_root = root.id.clone();
        let barrier_delete = barrier.clone();
        let delete_thread = thread::spawn(move || {
            barrier_delete.wait();
            delete_folder_tree_and_migrate(&delete_db, &delete_root)
        });

        let barrier_move = barrier;
        let move_target = target.id.clone();
        let move_paste = paste_id.clone();
        let move_thread = thread::spawn(move || {
            barrier_move.wait();
            let update = UpdatePasteRequest {
                content: None,
                name: None,
                language: None,
                language_is_manual: None,
                folder_id: Some(move_target.clone()),
                tags: None,
            };
            TransactionOps::move_paste_between_folders(
                &move_db,
                &move_paste,
                Some(move_target.as_str()),
                update,
            )
        });

        let delete_result = delete_thread.join().expect("delete join");
        assert!(
            delete_result.is_ok(),
            "delete flow should complete under concurrent move: {:?}",
            delete_result
        );
        let move_result = move_thread.join().expect("move join");
        assert!(
            move_result.is_ok()
                || matches!(
                    move_result,
                    Err(AppError::NotFound | AppError::BadRequest(_))
                ),
            "move should either succeed or fail with assignability rejection: {:?}",
            move_result
        );

        let current = db
            .pastes
            .get(&paste_id)
            .expect("paste lookup")
            .expect("paste should still exist");
        if let Some(folder_id) = current.folder_id.as_deref() {
            assert!(
                db.folders.get(folder_id).expect("folder lookup").is_some(),
                "paste must not reference a deleted folder"
            );
        }
        verify_folder_paste_counts(&db).expect("canonical folder counts");
    }
}
