//! Backend worker scheduling and delete undo tests.
use super::*;
use localpaste_core::models::paste::Paste;
use tempfile::TempDir;

struct TestWorkerState {
    _dir: TempDir,
    state: WorkerState,
    evt_rx: Receiver<CoreEvent>,
}

fn make_state() -> TestWorkerState {
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("db");
    let db = Database::new(db_path.to_str().expect("db path")).expect("db");
    let (evt_tx, evt_rx) = unbounded();
    TestWorkerState {
        _dir: dir,
        state: WorkerState {
            db,
            evt_tx,
            max_paste_size: 10 * 1024 * 1024,
            locks: Arc::new(PasteLockManager::default()),
            lock_owner_id: LockOwnerId::new("test-worker".to_string()),
            perf_log_enabled: false,
            query_cache: query::QueryCache::default(),
            delete_undo_seq: 0,
            deleted_paste_order: VecDeque::new(),
            deleted_paste_undo: HashMap::new(),
            persistent_delete_undo_startup_discarded: true,
        },
        evt_rx,
    }
}

fn stage_persisted_deleted_paste(
    worker: &mut TestWorkerState,
    id: &str,
    expires_at_ms: i64,
) -> String {
    let mut paste = Paste::new("content".to_string(), "deleted".to_string());
    paste.id = id.to_string();
    worker
        .state
        .db
        .pastes
        .create(&paste)
        .expect("seed deleted paste");
    let token = worker.state.next_deleted_paste_undo_token();
    {
        let guard = TransactionOps::acquire_folder_txn_guard(&worker.state.db).expect("guard");
        let deleted = TransactionOps::delete_paste_with_folder_staged_undo_locked(
            &worker.state.db,
            &guard,
            id,
            token.as_str(),
            expires_at_ms,
        )
        .expect("stage deleted paste");
        assert!(deleted, "paste should exist");
    }
    token
}

fn stage_deleted_paste(worker: &mut TestWorkerState, id: &str) -> String {
    let expires_at = Instant::now() + DELETE_UNDO_TTL;
    let expires_at_ms = Utc::now().timestamp_millis() + DELETE_UNDO_TTL.as_millis() as i64;
    let token = stage_persisted_deleted_paste(worker, id, expires_at_ms);
    worker
        .state
        .register_deleted_paste_undo(token.clone(), expires_at);
    token
}

#[test]
fn deleted_paste_undo_token_is_consumed_after_success() {
    let mut worker = make_state();
    let token = stage_deleted_paste(&mut worker, "alpha");

    assert!(worker.state.pending_deleted_paste_token(&token));
    worker.state.discard_deleted_paste_undo(&token);
    assert!(
        !worker.state.pending_deleted_paste_token(&token),
        "a consumed undo token must not restore the same tombstone twice"
    );
}

#[test]
fn duplicate_deleted_paste_restore_reports_nonretryable_expiration() {
    let mut worker = make_state();
    let token = stage_deleted_paste(&mut worker, "alpha");

    paste::handle_restore_deleted_paste(&mut worker.state, token.clone());
    assert!(matches!(
        worker
            .evt_rx
            .recv_timeout(Duration::from_millis(200))
            .expect("restore event"),
        CoreEvent::PasteRestored { .. }
    ));

    paste::handle_restore_deleted_paste(&mut worker.state, token.clone());
    match worker
        .evt_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("duplicate restore event")
    {
        CoreEvent::PasteRestoreFailed {
            undo_token,
            retryable,
            ..
        } => {
            assert_eq!(undo_token, token);
            assert!(!retryable);
        }
        other => panic!("expected duplicate restore failure, got {:?}", other),
    }
}

#[test]
fn deleted_paste_undo_rejects_expired_token() {
    let mut worker = make_state();
    let token = stage_deleted_paste(&mut worker, "alpha");
    worker
        .state
        .deleted_paste_undo
        .get_mut(token.as_str())
        .expect("registered undo")
        .expires_at = Instant::now() - Duration::from_secs(1);

    assert!(
        !worker.state.pending_deleted_paste_token(&token),
        "expired undo token should be pruned before restore"
    );
    assert!(!worker.state.deleted_paste_undo.contains_key(&token));
    assert!(!worker.state.deleted_paste_order.contains(&token));
    assert!(
        TransactionOps::restore_deleted_paste_by_token(&worker.state.db, &token)
            .expect("restore lookup")
            .is_none(),
        "expired memory token should discard the staged tombstone"
    );
}

#[test]
fn delete_undo_overflow_discards_oldest_persisted_token() {
    let mut worker = make_state();
    let mut tokens = Vec::new();
    for idx in 0..=DELETE_UNDO_LIMIT {
        tokens.push(stage_deleted_paste(
            &mut worker,
            format!("paste-{idx}").as_str(),
        ));
    }

    let oldest = tokens.first().expect("oldest token");
    let newest = tokens.last().expect("newest token");
    assert!(!worker.state.deleted_paste_undo.contains_key(oldest));
    assert!(!worker.state.deleted_paste_order.contains(oldest));
    assert_eq!(worker.state.deleted_paste_order.len(), DELETE_UNDO_LIMIT);
    assert!(
        TransactionOps::restore_deleted_paste_by_token(&worker.state.db, oldest)
            .expect("oldest restore lookup")
            .is_none(),
        "overflow pruning should discard the oldest persisted tombstone"
    );
    match worker
        .evt_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("overflow eviction event")
    {
        CoreEvent::PasteUndoEvicted { undo_token } => assert_eq!(undo_token, *oldest),
        other => panic!("expected PasteUndoEvicted event, got {:?}", other),
    }

    assert!(worker.state.deleted_paste_undo.contains_key(newest));
    assert!(worker.state.deleted_paste_order.contains(newest));
    assert!(
        TransactionOps::restore_deleted_paste_by_token(&worker.state.db, newest)
            .expect("newest restore lookup")
            .is_some(),
        "overflow pruning must preserve live newest undo tombstones"
    );
}

#[test]
fn expired_restore_emits_nonretryable_restore_failure() {
    let mut worker = make_state();
    let token = stage_deleted_paste(&mut worker, "alpha");
    worker
        .state
        .deleted_paste_undo
        .get_mut(token.as_str())
        .expect("registered undo")
        .expires_at = Instant::now() - Duration::from_secs(1);

    paste::handle_restore_deleted_paste(&mut worker.state, token.clone());

    match worker
        .evt_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("restore failure event")
    {
        CoreEvent::PasteRestoreFailed {
            undo_token,
            message,
            retryable,
        } => {
            assert_eq!(undo_token, token);
            assert_eq!(message, "Undo delete expired.");
            assert!(!retryable);
        }
        other => panic!("expected restore failure event, got {:?}", other),
    }
    assert!(!worker.state.deleted_paste_undo.contains_key(&token));
}

#[test]
fn deleted_paste_undo_is_pruned_after_idle_timeout() {
    let mut worker = make_state();
    let token = stage_deleted_paste(&mut worker, "alpha");
    worker
        .state
        .deleted_paste_undo
        .get_mut(token.as_str())
        .expect("registered undo")
        .expires_at = Instant::now() + Duration::from_millis(10);

    let (_cmd_tx, cmd_rx) = unbounded();
    let result = recv_command_or_prune_deleted_paste_undo(&cmd_rx, &mut worker.state)
        .expect("idle timeout should prune instead of disconnecting");

    assert!(
        result.is_none(),
        "idle timeout should not synthesize a backend command"
    );
    assert!(!worker.state.deleted_paste_undo.contains_key(&token));
    assert!(!worker.state.deleted_paste_order.contains(&token));
    assert!(
        TransactionOps::restore_deleted_paste_by_token(&worker.state.db, &token)
            .expect("restore lookup")
            .is_none(),
        "idle pruning should discard the staged tombstone"
    );
}

#[test]
fn persistent_delete_undo_is_discarded_before_blocking_on_startup() {
    let mut worker = make_state();
    worker.state.persistent_delete_undo_startup_discarded = false;
    let expired_token =
        stage_persisted_deleted_paste(&mut worker, "alpha", Utc::now().timestamp_millis() - 1);
    let live_token = stage_persisted_deleted_paste(
        &mut worker,
        "beta",
        Utc::now().timestamp_millis() + DELETE_UNDO_TTL.as_millis() as i64,
    );
    let (cmd_tx, cmd_rx) = unbounded();
    drop(cmd_tx);

    match recv_command_or_prune_deleted_paste_undo(&cmd_rx, &mut worker.state) {
        Err(RecvTimeoutError::Disconnected) => {}
        other => panic!("expected disconnected command channel, got {:?}", other),
    }

    assert!(worker.state.deleted_paste_undo.is_empty());
    assert!(worker.state.deleted_paste_order.is_empty());
    assert!(
        TransactionOps::restore_deleted_paste_by_token(&worker.state.db, &expired_token)
            .expect("expired restore lookup")
            .is_none(),
        "startup discard should remove expired persisted tombstones without an in-memory token"
    );
    assert!(
        TransactionOps::restore_deleted_paste_by_token(&worker.state.db, &live_token)
            .expect("live restore lookup")
            .is_none(),
        "startup discard should remove live persisted tombstones that cannot be rehydrated"
    );
}

#[test]
fn failed_restore_keeps_deleted_paste_undo_retryable() {
    let mut worker = make_state();
    let token = stage_deleted_paste(&mut worker, "alpha");
    let mut existing = Paste::new("live content".to_string(), "live".to_string());
    existing.id = "alpha".to_string();
    worker
        .state
        .db
        .pastes
        .create(&existing)
        .expect("seed conflicting paste");

    paste::handle_restore_deleted_paste(&mut worker.state, token.clone());

    match worker
        .evt_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("restore error event")
    {
        CoreEvent::PasteRestoreFailed {
            undo_token,
            message,
            retryable,
        } => {
            assert_eq!(undo_token, token);
            assert!(retryable);
            assert!(
                message.contains("already exists"),
                "expected collision error, got: {}",
                message
            );
        }
        other => panic!("expected restore error event, got {:?}", other),
    }
    assert!(
        worker.state.pending_deleted_paste_token(&token),
        "failed restore must preserve the undo token for retry"
    );
}

fn sidebar_search(query: &str) -> CoreCmd {
    CoreCmd::SearchPastes {
        collection: crate::backend::SidebarCollection::All,
        scope: localpaste_core::models::paste::SearchScope::Body,
        query: query.into(),
        limit: 16,
        folder_id: None,
        language: None,
    }
}

#[test]
fn selection_bypasses_both_running_searches_and_each_consumer_coalesces() {
    let test = make_state();
    let db = test.state.db.share().unwrap();
    let paste = Paste::new("Editable body".into(), "Editable paste".into());
    db.pastes.create(&paste).unwrap();
    let (started_tx, started_rx) = unbounded();
    let (continue_tx, continue_rx) = unbounded();
    let (evt_tx, evt_rx) = unbounded();
    let clock = query::QueryClock::default();
    let search = SearchWorker::spawn(evt_tx.clone(), clock.clone(), move |req, canceled| {
        started_tx.send(req.query.clone()).unwrap();
        if req.query.starts_with("running") {
            continue_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(canceled());
        }
        match req.route {
            query::SearchRoute::Standard { .. } => CoreEvent::SearchResults {
                collection: crate::backend::SidebarCollection::All,
                scope: req.scope,
                query: req.query.clone(),
                folder_id: None,
                language: None,
                items: vec![],
            },
            query::SearchRoute::Palette => CoreEvent::PaletteSearchResults {
                query: req.query.clone(),
                scope: req.scope,
                items: vec![],
            },
        }
    });
    let mut backend = spawn_interactive_backend(
        db,
        10 * 1024 * 1024,
        Arc::clone(&test.state.locks),
        test.state.lock_owner_id.clone(),
        search,
        clock,
        (evt_tx, evt_rx),
    );
    backend.cmd_tx.send(sidebar_search("running")).unwrap();
    backend
        .cmd_tx
        .send(CoreCmd::SearchPalette {
            scope: localpaste_core::models::paste::SearchScope::Body,
            query: "running picker".into(),
            limit: 16,
        })
        .unwrap();
    let timeout = Duration::from_secs(2);
    let mut running = [
        started_rx.recv_timeout(timeout).unwrap(),
        started_rx.recv_timeout(timeout).unwrap(),
    ];
    running.sort();
    assert_eq!(running, ["running", "running picker"]);

    for name in ["old sidebar", "latest sidebar"] {
        backend.cmd_tx.send(sidebar_search(name)).unwrap();
    }
    for name in ["old picker", "latest picker"] {
        backend
            .cmd_tx
            .send(CoreCmd::SearchPalette {
                scope: localpaste_core::models::paste::SearchScope::Body,
                query: name.into(),
                limit: 16,
            })
            .unwrap();
    }
    backend
        .cmd_tx
        .send(CoreCmd::GetPaste {
            id: paste.id.clone(),
            selection_epoch: 11,
        })
        .unwrap();
    // Selection completes while both searches are blocked. It also confirms
    // the interactive worker handled the replacement commands before release.
    assert!(matches!(
        backend.evt_rx.recv_timeout(timeout).unwrap(),
        CoreEvent::PasteLoaded { paste: read, selection_epoch: 11 } if read.id == paste.id
    ));

    continue_tx.send(()).unwrap();
    continue_tx.send(()).unwrap();
    let mut started = [
        started_rx.recv_timeout(timeout).unwrap(),
        started_rx.recv_timeout(timeout).unwrap(),
    ];
    started.sort();
    assert_eq!(started, ["latest picker", "latest sidebar"]);
    let mut replies = [false; 2];
    for _ in 0..2 {
        match backend.evt_rx.recv_timeout(timeout).unwrap() {
            CoreEvent::SearchResults { query, .. } if query == "latest sidebar" => {
                replies[0] = true
            }
            CoreEvent::PaletteSearchResults { query, .. } if query == "latest picker" => {
                replies[1] = true
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }
    assert_eq!(replies, [true; 2]);
    assert!(backend.evt_rx.try_recv().is_err());
    backend.shutdown_and_join(false, timeout).unwrap();
}

#[test]
fn search_discards_a_canceled_consumer_and_retries_on_local_write() {
    let (started_tx, started_rx) = unbounded();
    let (continue_tx, continue_rx) = unbounded();
    let (evt_tx, evt_rx) = unbounded();
    let clock = query::QueryClock::default();
    let cache = query::QueryCache::new(clock.clone());
    clock.subscribe();
    let mut calls = 0;
    let search = SearchWorker::spawn(evt_tx, clock, move |req, canceled| {
        calls += 1;
        started_tx.send(calls).unwrap();
        if calls < 3 {
            continue_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(
                canceled(),
                "cancel and database invalidation both interrupt scans"
            );
        }
        CoreEvent::PaletteSearchResults {
            query: req.query.clone(),
            scope: req.scope,
            items: vec![],
        }
    });
    let request = || SearchRequest {
        route: query::SearchRoute::Palette,
        query: "find".into(),
        limit: 16,
        scope: localpaste_core::models::paste::SearchScope::Body,
    };
    let timeout = Duration::from_secs(2);
    search.submit(request());
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 1);
    search.cancel(SearchConsumer::Picker);
    continue_tx.send(()).unwrap();
    search.submit(request());
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 2);
    cache.invalidate();
    continue_tx.send(()).unwrap();
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 3);
    assert!(matches!(
        evt_rx.recv_timeout(timeout).unwrap(),
        CoreEvent::QueryAt { generation: 1, event } if matches!(*event, CoreEvent::PaletteSearchResults { .. })
    ));
    assert!(evt_rx.try_recv().is_err());
}

#[test]
fn api_writes_and_matching_refreshes_allow_the_active_search_to_finish() {
    let (started_tx, started_rx) = unbounded();
    let (continue_tx, continue_rx) = unbounded();
    let (evt_tx, evt_rx) = unbounded();
    let clock = query::QueryClock::default();
    let api_generation = clock.subscribe();
    let mut calls = 0;
    let search = SearchWorker::spawn(evt_tx, clock, move |req, canceled| {
        calls += 1;
        started_tx.send(calls).unwrap();
        if calls == 1 {
            continue_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(!canceled(), "the running query still belongs to the picker");
        }
        CoreEvent::PaletteSearchResults {
            query: format!("{} {calls}", req.query),
            scope: req.scope,
            items: vec![],
        }
    });
    let request = || SearchRequest {
        route: query::SearchRoute::Palette,
        query: "find".into(),
        limit: 16,
        scope: localpaste_core::models::paste::SearchScope::Body,
    };
    let timeout = Duration::from_secs(2);
    search.submit(request());
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 1);
    for _ in 0..20 {
        api_generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        search.submit(request());
    }
    continue_tx.send(()).unwrap();
    assert_eq!(started_rx.recv_timeout(timeout).unwrap(), 2);
    for expected in ["find 1", "find 2"] {
        let CoreEvent::QueryAt {
            generation: 0,
            event,
        } = evt_rx.recv_timeout(timeout).unwrap()
        else {
            panic!("expected a result at the current local write generation");
        };
        assert!(
            matches!(*event, CoreEvent::PaletteSearchResults { query, .. } if query == expected)
        );
    }
    assert!(evt_rx.try_recv().is_err());
}
