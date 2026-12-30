//! Selection transitions and locks while draft saves settle.

use super::*;

#[test]
fn select_paste_dirty_or_metadata_dirty_defers_switch_until_save_ack() {
    #[derive(Clone, Copy)]
    enum DeferredKind {
        Content,
        Metadata,
    }

    let cases = [DeferredKind::Content, DeferredKind::Metadata];
    for kind in cases {
        let mut harness = make_app();
        harness
            .app
            .all_pastes
            .push(test_summary("beta", "Beta", None, 4));
        harness.app.pastes = harness.app.all_pastes.clone().into();

        match kind {
            DeferredKind::Content => {
                set_active_content(&mut harness.app, "edited");
                harness.app.save_status = SaveStatus::Dirty;
                harness.app.last_edit_at = Some(Instant::now());
            }
            DeferredKind::Metadata => {
                harness.app.metadata_dirty = true;
                harness.app.edit_name = "Alpha renamed".to_string();
                harness.app.edit_tags = "tag-a".to_string();
            }
        }

        assert!(harness.app.select_paste("beta".to_string()));
        assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
        assert_eq!(harness.app.pending_selection_id.as_deref(), Some("beta"));

        match (kind, recv_cmd(&harness.cmd_rx)) {
            (DeferredKind::Content, CoreCmd::UpdatePasteVirtual { id, content, .. }) => {
                assert_eq!(id, "alpha");
                assert_eq!(content.to_string(), "edited");
            }
            (DeferredKind::Metadata, CoreCmd::UpdatePasteMeta { id, .. }) => {
                assert_eq!(id, "alpha");
            }
            (_, other) => panic!("unexpected command: {:?}", other),
        }

        let mut saved = Paste::new(
            match kind {
                DeferredKind::Content => "edited".to_string(),
                DeferredKind::Metadata => "content".to_string(),
            },
            "Alpha renamed".to_string(),
        );
        saved.id = "alpha".to_string();
        if matches!(kind, DeferredKind::Metadata) {
            saved.tags = vec!["tag-a".to_string()];
            harness
                .app
                .apply_event(CoreEvent::PasteMetaSaved { paste: saved });
        } else {
            harness
                .app
                .apply_event(CoreEvent::PasteSaved { paste: saved });
        }

        assert!(harness.app.pending_selection_id.is_none());
        assert_eq!(harness.app.selected_id.as_deref(), Some("beta"));
        match recv_cmd(&harness.cmd_rx) {
            CoreCmd::GetPaste { id, .. } => assert_eq!(id, "beta"),
            other => panic!("unexpected command: {:?}", other),
        }
    }
}

#[test]
fn select_paste_while_content_save_in_flight_queues_pending_without_switching() {
    let mut harness = make_app();
    harness
        .app
        .all_pastes
        .push(test_summary("beta", "Beta", None, 4));
    harness.app.pastes = harness.app.all_pastes.clone().into();
    harness.app.save_status = SaveStatus::Saving;
    harness.app.save_in_flight = true;

    assert!(harness.app.select_paste("beta".to_string()));
    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("beta"));
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn in_flight_selection_uses_latest_pending_target() {
    let mut harness = make_app();
    harness
        .app
        .all_pastes
        .push(test_summary("beta", "Beta", None, 4));
    harness
        .app
        .all_pastes
        .push(test_summary("gamma", "Gamma", None, 4));
    harness.app.pastes = harness.app.all_pastes.clone().into();
    harness.app.save_status = SaveStatus::Saving;
    harness.app.save_in_flight = true;
    assert!(harness.app.select_paste("beta".to_string()));
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("beta"));
    assert!(harness.app.select_paste("gamma".to_string()));
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("gamma"));
    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));

    let mut saved = Paste::new("content".to_string(), "Alpha".to_string());
    saved.id = "alpha".to_string();
    harness
        .app
        .apply_event(CoreEvent::PasteSaved { paste: saved });

    assert!(harness.app.pending_selection_id.is_none());
    assert_eq!(harness.app.selected_id.as_deref(), Some("gamma"));
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::GetPaste { id, .. } => assert_eq!(id, "gamma"),
        other => panic!("unexpected command: {:?}", other),
    }
}

#[test]
fn paste_created_reads_latest_body_under_the_edit_lock() {
    let mut harness = make_app();
    let app = &mut harness.app;
    let mut paste = Paste::new(String::new(), "new-note".into());
    let id = paste.id.clone();
    app.apply_event(CoreEvent::PasteCreated {
        request_id: None,
        paste: paste.clone(),
    });
    assert!(app.locks.begin_mutation([id.as_str()], None).is_err());
    let CoreCmd::GetPaste {
        id: requested,
        selection_epoch,
    } = recv_cmd(&harness.cmd_rx)
    else {
        panic!("expected a fresh read after taking the lock");
    };
    assert_eq!(requested, id);
    paste.content = "edited through API".into();
    app.apply_event(CoreEvent::PasteLoaded {
        paste,
        selection_epoch,
    });
    assert_eq!(app.active_snapshot(), "edited through API");
}

#[test]
fn paste_created_while_dirty_preserves_current_buffers_until_switch_completes() {
    let mut harness = make_app();
    set_active_content(&mut harness.app, "edited-old");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.last_edit_at = Some(Instant::now());

    let mut created = Paste::new("new-content".to_string(), "new-note".to_string());
    created.id = "new-id".to_string();
    harness.app.apply_event(CoreEvent::PasteCreated {
        request_id: None,
        paste: created,
    });

    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("new-id"));
    assert_eq!(harness.app.active_snapshot(), "edited-old");
    assert!(matches!(harness.app.save_status, SaveStatus::Saving));
    assert!(harness.app.save_in_flight);

    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::UpdatePasteVirtual { id, content, .. } => {
            assert_eq!(id, "alpha");
            assert_eq!(content.to_string(), "edited-old");
        }
        other => panic!("unexpected command: {:?}", other),
    }

    let mut saved = Paste::new("edited-old".to_string(), "Alpha".to_string());
    saved.id = "alpha".to_string();
    harness
        .app
        .apply_event(CoreEvent::PasteSaved { paste: saved });

    assert!(harness.app.pending_selection_id.is_none());
    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::GetPaste { id, .. } => assert_eq!(id, "new-id"),
        other => panic!("unexpected command: {:?}", other),
    }
}

#[test]
fn selection_switch_paths_keep_current_selection_when_new_lock_acquire_fails() {
    #[derive(Clone, Copy)]
    enum SwitchPath {
        SelectLoadedPaste,
        SelectPaste,
    }

    let paths = [SwitchPath::SelectLoadedPaste, SwitchPath::SelectPaste];
    for path in paths {
        let mut harness = make_app();
        let baseline_selected_id = harness.app.selected_id.clone().expect("selected id");
        let baseline_selected_content = harness.app.active_snapshot();
        let baseline_selected_paste_id = harness
            .app
            .selected_paste
            .as_ref()
            .map(|paste| paste.id.clone())
            .expect("selected paste");
        harness
            .app
            .all_pastes
            .push(test_summary("beta", "Beta", None, 12));
        harness.app.pastes = harness.app.all_pastes.clone().into();

        if matches!(path, SwitchPath::SelectPaste) {
            harness
                .app
                .locks
                .acquire("alpha", &harness.app.lock_owner_id)
                .expect("acquire selected alpha lock");
        }

        let locks = harness.app.locks.clone();
        let _mutation_guard = locks
            .begin_mutation(["beta"], None)
            .expect("start mutation guard");

        match path {
            SwitchPath::SelectLoadedPaste => {
                let mut beta = Paste::new("beta-content".to_string(), "Beta".to_string());
                beta.id = "beta".to_string();
                harness.app.select_loaded_paste(beta);
            }
            SwitchPath::SelectPaste => {
                assert!(
                    !harness.app.select_paste("beta".to_string()),
                    "lock acquisition failure should reject switching selection"
                );
                assert!(matches!(
                    harness.cmd_rx.try_recv(),
                    Err(TryRecvError::Empty)
                ));
            }
        }

        assert_eq!(
            harness.app.selected_id.as_deref(),
            Some(baseline_selected_id.as_str())
        );
        assert_eq!(
            harness.app.active_snapshot(),
            baseline_selected_content.as_str()
        );
        assert_eq!(
            harness
                .app
                .selected_paste
                .as_ref()
                .map(|paste| paste.id.as_str()),
            Some(baseline_selected_paste_id.as_str())
        );
        if matches!(path, SwitchPath::SelectPaste) {
            assert!(
                locks.is_locked("alpha").expect("alpha lock state"),
                "existing selection lock should remain held"
            );
        }
        assert_eq!(
            harness
                .app
                .status
                .as_ref()
                .map(|status| status.text.as_str()),
            Some("Lock acquire failed; close and reopen the paste.")
        );
    }
}

#[test]
fn select_paste_rolls_back_pending_when_metadata_dispatch_fails_with_content_in_flight() {
    let TestHarness {
        _dir: _guard,
        _highlight_requests,
        mut app,
        cmd_rx,
    } = make_app();
    drop(cmd_rx);

    app.all_pastes.push(test_summary("beta", "Beta", None, 4));
    app.pastes = app.all_pastes.clone().into();
    app.metadata_dirty = true;
    app.edit_name = "Alpha renamed".to_string();
    app.save_status = SaveStatus::Dirty;
    app.save_in_flight = true;
    app.last_edit_at = Some(Instant::now());

    assert!(!app.select_paste("beta".to_string()));
    assert_eq!(app.selected_id.as_deref(), Some("alpha"));
    assert!(app.pending_selection_id.is_none());
    assert!(matches!(app.save_status, SaveStatus::Dirty));
    assert!(!app.save_in_flight);
    assert!(app.metadata_dirty);
    assert!(!app.metadata_save_in_flight);
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("Metadata save failed: backend unavailable.")
    );
}

#[test]
fn save_error_clears_pending_selection_and_keeps_current_selection() {
    let mut harness = make_app();
    harness
        .app
        .all_pastes
        .push(test_summary("beta", "Beta", None, 4));
    harness.app.pastes = harness.app.all_pastes.clone().into();
    set_active_content(&mut harness.app, "edited");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.last_edit_at = Some(Instant::now());

    assert!(harness.app.select_paste("beta".to_string()));
    let _ = recv_cmd(&harness.cmd_rx);
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("beta"));

    harness.app.apply_event(CoreEvent::Error {
        source: CoreErrorSource::SaveContent,
        message: "Update failed: injected".to_string(),
    });

    assert!(harness.app.pending_selection_id.is_none());
    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}
