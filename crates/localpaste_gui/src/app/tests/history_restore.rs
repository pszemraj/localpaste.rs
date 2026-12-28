//! Atomic history restoration and editor ownership tests.

use super::*;

#[test]
fn restore_submits_one_command_and_keeps_draft_on_failure() {
    let mut harness = make_app();
    let app = &mut harness.app;
    app.version_ui.history_modal_open = true;
    app.version_ui.history_restore_confirm_target = Some(42);
    set_active_content(app, "D");
    app.save_status = SaveStatus::Dirty;
    app.edit_name = "renamed".into();
    app.edit_language = Some("rust".into());
    app.edit_language_is_manual = true;
    app.edit_tags = "one, two".into();
    app.metadata_dirty = true;
    app.metadata_save_in_flight = true;
    app.restore_selected_history_version();
    assert!(harness.cmd_rx.is_empty());
    app.metadata_save_in_flight = false;
    app.restore_selected_history_version();
    let CoreCmd::RestoreVersion {
        id,
        version_id_ms,
        draft: Some(draft),
    } = recv_cmd(&harness.cmd_rx)
    else {
        panic!("expected restore with draft");
    };
    assert_eq!(id, "alpha");
    assert_eq!(version_id_ms, 42);
    assert_eq!(draft.content, "D");
    assert_eq!(draft.name.as_deref(), Some("renamed"));
    assert_eq!(draft.language.as_deref(), Some("rust"));
    assert!(draft.language_is_manual);
    assert_eq!(draft.tags.unwrap(), ["one", "two"]);
    assert!(harness.cmd_rx.is_empty());
    app.apply_event(CoreEvent::PasteVersionRestoreFailed {
        id: "other".into(),
        message: "stale".into(),
    });
    assert!(app.restore_transition_active());
    app.apply_event(CoreEvent::PasteVersionRestoreFailed {
        id,
        message: "failed".into(),
    });
    assert!(!app.restore_transition_active());
    assert!(app.version_ui.history_modal_open);
    assert!(app.metadata_dirty);
    assert_eq!(app.save_status, SaveStatus::Dirty);
    assert_eq!(app.active_snapshot(), "D");
    assert_eq!(app.edit_name, "renamed");
}

#[test]
fn renaming_does_not_reparse_unchanged_api_tags_on_save_or_restore() {
    for restore in [false, true] {
        let mut harness = make_app();
        let app = &mut harness.app;
        let mut paste = app.selected_paste.clone().unwrap();
        paste.tags = vec!["New York, NY".into(), "Review".into(), "review".into()];
        app.select_loaded_paste(paste);
        app.edit_name = "New title".into();
        app.refresh_metadata_dirty();
        if restore {
            app.version_ui.history_restore_confirm_target = Some(42);
            app.restore_selected_history_version();
        } else {
            app.save_metadata_now();
        }
        match recv_cmd(&harness.cmd_rx) {
            CoreCmd::RestoreVersion {
                draft: Some(draft), ..
            } => assert!(draft.tags.is_none()),
            CoreCmd::UpdatePasteMeta { tags, .. } => assert!(tags.is_none()),
            other => panic!("unexpected command: {other:?}"),
        }
    }
}

#[test]
fn history_pauses_only_automatic_saves() {
    for explicit in [false, true] {
        let mut harness = make_app();
        let app = &mut harness.app;
        app.version_ui.history_modal_open = true;
        app.save_status = SaveStatus::Dirty;
        app.last_edit_at = Some(Instant::now() - app.autosave_delay);
        app.maybe_autosave();
        assert!(harness.cmd_rx.is_empty());
        if explicit {
            app.save_now();
        } else {
            app.close_history_modal();
            app.maybe_autosave();
        }
        assert!(matches!(
            recv_cmd(&harness.cmd_rx),
            CoreCmd::UpdatePasteVirtual { .. }
        ));
    }
}

#[test]
fn version_refresh_reloads_selected_snapshot_after_prior_load_failure() {
    let mut harness = make_app();
    harness.app.selected_id = Some("alpha".to_string());
    harness.app.version_ui.history_selected_index = 1;
    harness.app.version_ui.history_versions = vec![localpaste_core::models::paste::VersionMeta {
        version_id_ms: 42,
        created_at: chrono::Utc::now(),
        content_hash: "hash".to_string(),
        len: 4,
        language: None,
        language_is_manual: false,
    }];
    harness.app.version_ui.history_snapshot = None;
    harness.app.version_ui.history_loading_snapshot_id = None;

    let refreshed_items = vec![localpaste_core::models::paste::VersionMeta {
        version_id_ms: 42,
        created_at: chrono::Utc::now(),
        content_hash: "hash".to_string(),
        len: 4,
        language: None,
        language_is_manual: false,
    }];
    harness.app.apply_event(CoreEvent::PasteVersionsLoaded {
        id: "alpha".to_string(),
        items: refreshed_items,
    });

    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::GetPasteVersion { id, version_id_ms } => {
            assert_eq!(id, "alpha");
            assert_eq!(version_id_ms, 42);
        }
        other => panic!("expected GetPasteVersion command, got {:?}", other),
    }
}

#[test]
fn content_save_refreshes_open_history_modal_for_active_paste() {
    let mut harness = make_app();
    harness.app.selected_id = Some("alpha".to_string());
    harness.app.version_ui.history_modal_open = true;
    harness.app.version_history_limit = 250;

    let mut saved = Paste::new("updated".to_string(), "Alpha".to_string());
    saved.id = "alpha".to_string();

    harness
        .app
        .apply_event(CoreEvent::PasteSaved { paste: saved });

    match harness
        .cmd_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("expected version refresh command")
    {
        CoreCmd::ListPasteVersions { id, limit } => {
            assert_eq!(id, "alpha");
            assert_eq!(limit, 250);
        }
        other => panic!("expected ListPasteVersions command, got {:?}", other),
    }
}

#[test]
fn restore_to_version_invalidates_active_search_dispatch_state() {
    let mut harness = make_app();
    harness.app.search_query = "alpha".to_string();
    harness.app.search_last_sent = "alpha".to_string();
    harness.app.search_last_input_at = None;
    harness.app.selected_id = Some("alpha".to_string());

    harness.app.version_ui.history_restore_in_flight_paste_id = Some("alpha".into());
    let mut restore_paste = Paste::new("restore content".to_string(), "Alpha".to_string());
    restore_paste.id = "alpha".to_string();

    harness.app.apply_event(CoreEvent::PasteVersionRestored {
        paste: restore_paste,
    });

    assert!(
        harness.app.search_last_sent.is_empty(),
        "restore should force a new backend search when query text is unchanged"
    );
    assert!(
        harness.app.search_last_input_at.is_some(),
        "search dispatch timestamp should be rewound so maybe_dispatch_search sends immediately"
    );
}

#[test]
fn restore_to_version_reprojects_sidebar_filters_without_search_query() {
    let mut harness = make_app();
    harness.app.all_pastes = vec![
        test_summary("alpha", "Alpha", Some("rust"), 7),
        test_summary("beta", "Beta", Some("rust"), 5),
    ];
    harness.app.pastes = harness.app.all_pastes.clone().into();
    harness
        .app
        .set_active_language_filter(Some("rust".to_string()));
    harness.app.selected_id = Some("alpha".to_string());

    harness.app.version_ui.history_restore_in_flight_paste_id = Some("alpha".into());
    let mut restore_paste = Paste::new("restore content".to_string(), "Alpha".to_string());
    restore_paste.id = "alpha".to_string();
    restore_paste.language = Some("python".to_string());
    restore_paste.language_is_manual = true;

    harness.app.apply_event(CoreEvent::PasteVersionRestored {
        paste: restore_paste,
    });

    assert_eq!(
        harness
            .app
            .pastes
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        vec!["beta"],
        "restore should immediately reproject active language-filter results"
    );
    assert_eq!(harness.app.selected_id.as_deref(), Some("beta"));
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::GetPaste { id, .. } => assert_eq!(id, "beta"),
        other => panic!("expected GetPaste command, got {:?}", other),
    }
}

#[test]
fn history_restore_confirm_keeps_original_target_after_selection_changes() {
    let mut harness = make_app();
    let version = |version_id_ms| localpaste_core::models::paste::VersionMeta {
        version_id_ms,
        created_at: chrono::Utc::now(),
        content_hash: format!("hash-{version_id_ms}"),
        len: 4,
        language: None,
        language_is_manual: false,
    };
    harness.app.version_ui.history_versions = vec![version(41), version(42)];
    harness.app.version_ui.history_selected_index = 1;

    harness.app.open_history_restore_confirm();
    assert_eq!(
        harness.app.version_ui.history_restore_confirm_target,
        Some(41)
    );

    harness.app.version_ui.history_selected_index = 2;
    harness.app.restore_selected_history_version();

    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::RestoreVersion {
            id,
            version_id_ms,
            draft,
        } => {
            assert_eq!(id, "alpha");
            assert_eq!(version_id_ms, 41);
            assert!(draft.is_none());
        }
        other => panic!("expected RestoreVersion command, got {:?}", other),
    }
    assert_eq!(
        harness
            .app
            .version_ui
            .history_restore_in_flight_paste_id
            .as_deref(),
        Some("alpha")
    );
    assert!(harness
        .app
        .version_ui
        .history_restore_confirm_target
        .is_none());
}

#[test]
fn history_restore_rejects_preexisting_content_save_without_queue() {
    let mut harness = make_app();
    harness.app.version_ui.history_versions = vec![localpaste_core::models::paste::VersionMeta {
        version_id_ms: 42,
        created_at: chrono::Utc::now(),
        content_hash: "hash".to_string(),
        len: 4,
        language: None,
        language_is_manual: false,
    }];
    harness.app.version_ui.history_selected_index = 1;
    harness.app.open_history_restore_confirm();
    harness.app.save_status = SaveStatus::Saving;
    harness.app.save_in_flight = true;

    harness.app.restore_selected_history_version();

    assert!(harness
        .app
        .version_ui
        .history_restore_confirm_target
        .is_some());
    assert_eq!(
        harness
            .app
            .status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("Wait for the current save to finish before restoring.")
    );
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn deferred_save_rollback_restores_dirty_flags_after_partial_dispatch() {
    let mut harness = make_app();
    harness.app.save_in_flight = true;
    harness.app.save_status = SaveStatus::Saving;
    harness.app.save_request_revision = Some(7);
    harness.app.last_edit_at = None;
    harness.app.metadata_save_in_flight = true;
    harness.app.metadata_dirty = false;
    harness.app.metadata_save_request = Some(MetadataDraftSnapshot {
        name: "Alpha".to_string(),
        language: None,
        language_is_manual: false,
        tags_csv: String::new(),
    });

    crate::app::deferred_saves::rollback_deferred_save_dispatches(&mut harness.app, true, true);

    assert!(!harness.app.save_in_flight);
    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));
    assert!(harness.app.save_request_revision.is_none());
    assert!(harness.app.last_edit_at.is_some());
    assert!(!harness.app.metadata_save_in_flight);
    assert!(harness.app.metadata_dirty);
    assert!(harness.app.metadata_save_request.is_none());
}

#[test]
fn history_restore_in_flight_blocks_selection_switches_until_matching_ack() {
    let mut harness = make_app();
    harness.app.all_pastes = vec![
        test_summary("alpha", "Alpha", None, 7),
        test_summary("beta", "Beta", None, 5),
    ];
    harness.app.pastes = harness.app.all_pastes.clone().into();
    harness
        .app
        .locks
        .acquire("alpha", &harness.app.lock_owner_id)
        .expect("acquire alpha lock");
    harness.app.version_ui.history_restore_in_flight_paste_id = Some("alpha".to_string());

    assert!(harness.app.restore_transition_active());
    assert!(!harness.app.select_paste("beta".to_string()));
    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert!(
        harness
            .app
            .locks
            .is_locked("alpha")
            .expect("alpha lock state"),
        "pending restore should keep the current paste locked until ack/error"
    );
    assert_eq!(
        harness
            .app
            .status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("Restore in progress. The editor is temporarily read-only.")
    );
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));

    let mut restore_paste = Paste::new("restore content".to_string(), "Alpha".to_string());
    restore_paste.id = "alpha".to_string();
    harness.app.apply_event(CoreEvent::PasteVersionRestored {
        paste: restore_paste,
    });

    assert!(harness
        .app
        .version_ui
        .history_restore_in_flight_paste_id
        .is_none());

    assert!(harness.app.select_paste("beta".to_string()));
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::GetPaste { id, .. } => assert_eq!(id, "beta"),
        other => panic!("expected GetPaste command, got {:?}", other),
    }
}

#[test]
fn history_restore_in_flight_preserves_selection_across_list_reprojection() {
    let mut harness = make_app();
    harness.app.all_pastes = vec![
        test_summary("alpha", "Alpha", None, 7),
        test_summary("beta", "Beta", None, 5),
    ];
    harness.app.pastes = vec![test_summary("beta", "Beta", None, 5)].into();
    harness
        .app
        .locks
        .acquire("alpha", &harness.app.lock_owner_id)
        .expect("acquire alpha lock");
    harness.app.version_ui.history_restore_in_flight_paste_id = Some("alpha".to_string());

    harness.app.ensure_selection_after_list_update();

    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert!(
        harness
            .app
            .locks
            .is_locked("alpha")
            .expect("alpha lock state"),
        "filter/search reprojection should not release the selected paste lock during restore"
    );
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn restore_transition_is_inactive_without_selected_or_pending_restore_paste() {
    let mut harness = make_app();
    harness.app.selected_id = None;
    harness.app.selected_paste = None;
    harness.app.version_ui.history_restore_in_flight_paste_id = None;

    assert!(
        !harness.app.restore_transition_active(),
        "lack of selection must not be mistaken for a pending restore fence"
    );
}

#[test]
fn content_save_error_does_not_clear_restore_pending_for_other_paste() {
    let mut harness = make_app();
    harness.app.selected_id = Some("beta".to_string());
    harness.app.save_in_flight = true;
    harness.app.save_status = SaveStatus::Saving;
    harness.app.version_ui.history_restore_in_flight_paste_id = Some("alpha".to_string());

    harness.app.apply_event(CoreEvent::Error {
        source: crate::backend::CoreErrorSource::SaveContent,
        message: "Update failed: backend unavailable.".to_string(),
    });

    assert_eq!(
        harness
            .app
            .version_ui
            .history_restore_in_flight_paste_id
            .as_deref(),
        Some("alpha")
    );
}

#[test]
fn history_restore_in_flight_blocks_create_delete_and_paste_as_new_requests() {
    let mut harness = make_app();
    let ctx = eframe::egui::Context::default();
    harness.app.version_ui.history_restore_in_flight_paste_id = Some("alpha".to_string());

    harness
        .app
        .create_new_paste_with_content("hello".to_string());
    harness.app.delete_selected();
    harness
        .app
        .send_palette_delete(&egui::Context::default(), "alpha".to_string());
    harness.app.request_paste_as_new(&ctx);

    assert_eq!(harness.app.paste_as_new_pending_frames, 0);
    assert!(harness.app.paste_as_new_clipboard_requested_at.is_none());
    assert_eq!(
        harness
            .app
            .status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("Restore in progress. The editor is temporarily read-only.")
    );
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn history_restore_in_flight_blocks_dirtying_and_save_dispatches() {
    let mut harness = make_app();
    harness.app.version_ui.history_restore_in_flight_paste_id = Some("alpha".to_string());

    harness.app.mark_dirty();
    assert!(matches!(harness.app.save_status, SaveStatus::Saved));
    assert!(harness.app.last_edit_at.is_none());

    set_active_content(&mut harness.app, "auto-save");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.last_edit_at =
        Some(Instant::now() - harness.app.autosave_delay - Duration::from_millis(5));
    harness.app.maybe_autosave();
    assert!(!harness.app.save_in_flight);
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));

    harness.app.save_now();
    assert!(!harness.app.save_in_flight);
    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));

    harness.app.metadata_dirty = true;
    harness.app.save_metadata_now();
    assert!(!harness.app.metadata_save_in_flight);
    assert!(harness.app.metadata_dirty);
    assert_eq!(
        harness
            .app
            .status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("Restore in progress. The editor is temporarily read-only.")
    );
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn close_waits_for_restore_and_stays_cancelled_on_failure() {
    for success in [true, false] {
        let (mut harness, tx) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut harness.app;
        app.version_ui.history_restore_in_flight_paste_id = Some("alpha".into());
        let mut input = egui::RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .events
            .push(egui::ViewportEvent::Close);
        let output = run_full_update_with_input(app, &ctx, input);
        assert!(output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose));
        let mut paste = Paste::new("A".into(), "Alpha".into());
        paste.id = "alpha".into();
        tx.send(if success {
            CoreEvent::PasteVersionRestored { paste }
        } else {
            CoreEvent::PasteVersionRestoreFailed {
                id: paste.id,
                message: "failed".into(),
            }
        })
        .unwrap();
        let output = run_discovery_frame_once(app, &ctx, vec![]);
        assert_eq!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::Close),
            success
        );
    }
}
