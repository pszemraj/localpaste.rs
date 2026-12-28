//! Save/autosave and metadata command emission tests.

use super::*;
use crate::backend::CoreErrorSource;
use localpaste_core::env::{env_lock, EnvGuard};

#[test]
fn paste_meta_saved_refilters_when_selected_paste_leaves_active_scope() {
    let mut harness = make_app();
    harness.app.apply_event(CoreEvent::PasteList {
        items: vec![
            test_summary("alpha", "Alpha", Some("rust"), 7),
            test_summary("beta", "Beta", Some("rust"), 7),
        ],
    });
    harness
        .app
        .set_active_collection(SidebarCollection::Unfiled);
    harness.app.select_paste("alpha".to_string());

    let mut moved = Paste::new("moved".to_string(), "Alpha".to_string());
    moved.id = "alpha".to_string();
    moved.folder_id = Some("folder-z".to_string());
    moved.language = Some("rust".to_string());
    harness
        .app
        .apply_event(CoreEvent::PasteMetaSaved { paste: moved });

    assert_eq!(harness.app.pastes.len(), 1);
    assert_eq!(harness.app.pastes[0].id, "beta");
    assert_eq!(harness.app.selected_id.as_deref(), Some("beta"));
}

#[test]
fn save_metadata_now_mode_matrix_emits_expected_language_and_tags() {
    struct MetadataSaveCase {
        name: &'static str,
        language: Option<&'static str>,
        language_is_manual: bool,
        tags_csv: &'static str,
        expected_language: Option<&'static str>,
        expected_manual_flag: bool,
        expected_tags: Option<Vec<&'static str>>,
    }

    let cases = [
        MetadataSaveCase {
            name: "Script One",
            language: Some("python"),
            language_is_manual: true,
            tags_csv: "rust, CLI, rust, cli, ",
            expected_language: Some("python"),
            expected_manual_flag: true,
            expected_tags: Some(vec!["rust", "CLI"]),
        },
        MetadataSaveCase {
            name: "Auto Language",
            language: Some("python"),
            language_is_manual: false,
            tags_csv: "",
            expected_language: None,
            expected_manual_flag: false,
            expected_tags: Some(Vec::new()),
        },
    ];

    for case in cases {
        let mut harness = make_app();
        harness.app.selected_paste.as_mut().unwrap().tags = vec!["previous".into()];
        harness.app.metadata_dirty = true;
        harness.app.edit_name = case.name.to_string();
        harness.app.edit_language = case.language.map(str::to_string);
        harness.app.edit_language_is_manual = case.language_is_manual;
        harness.app.edit_tags = case.tags_csv.to_string();

        harness.app.save_metadata_now();
        assert!(harness.app.metadata_dirty);
        assert!(harness.app.metadata_save_in_flight);

        match recv_cmd(&harness.cmd_rx) {
            CoreCmd::UpdatePasteMeta {
                id,
                name,
                language,
                language_is_manual,
                folder_id,
                tags,
            } => {
                assert_eq!(id, "alpha");
                assert_eq!(name.as_deref(), Some(case.name));
                assert_eq!(language.as_deref(), case.expected_language);
                assert_eq!(language_is_manual, Some(case.expected_manual_flag));
                assert!(folder_id.is_none());
                let expected_tags = case.expected_tags.as_ref().map(|values| {
                    values
                        .iter()
                        .map(|value| (*value).to_string())
                        .collect::<Vec<_>>()
                });
                assert_eq!(tags, expected_tags);
            }
            other => panic!("unexpected command: {:?}", other),
        }
    }
}

#[test]
fn save_events_during_active_search_force_fresh_backend_search() {
    #[derive(Clone, Copy)]
    enum SaveEventKind {
        Metadata,
        Content,
    }

    let events = [SaveEventKind::Metadata, SaveEventKind::Content];
    for event in events {
        let mut harness = make_app();
        harness.app.search_query = "alpha".to_string();
        harness.app.search_last_sent = "alpha".to_string();

        let mut paste = Paste::new("updated body".to_string(), "Alpha-renamed".to_string());
        paste.id = "alpha".to_string();
        match event {
            SaveEventKind::Metadata => harness.app.apply_event(CoreEvent::PasteMetaSaved { paste }),
            SaveEventKind::Content => harness.app.apply_event(CoreEvent::PasteSaved { paste }),
        }

        assert!(
            harness.app.search_last_sent.is_empty(),
            "save event should invalidate cached search query"
        );

        harness.app.maybe_dispatch_search(SearchSurface::Sidebar);
        match recv_cmd(&harness.cmd_rx) {
            CoreCmd::SearchPastes {
                collection: crate::backend::SidebarCollection::All,
                scope: localpaste_core::models::paste::SearchScope::All,
                query,
                ..
            } => assert_eq!(query, "alpha"),
            other => panic!("unexpected command: {:?}", other),
        }
    }
}

#[test]
fn authoritative_paste_events_resort_sidebar_by_updated_at_matrix() {
    #[derive(Clone, Copy)]
    enum SaveEventKind {
        Metadata,
        Content,
        Restore,
    }

    let older = Utc::now() - chrono::Duration::minutes(10);
    let newer = Utc::now() - chrono::Duration::minutes(5);
    let newest = Utc::now();

    for event in [
        SaveEventKind::Metadata,
        SaveEventKind::Content,
        SaveEventKind::Restore,
    ] {
        let mut harness = make_app();
        let mut alpha = test_summary("alpha", "Alpha", None, 7);
        alpha.updated_at = older;
        let mut beta = test_summary("beta", "Beta", None, 7);
        beta.updated_at = newer;
        harness.app.all_pastes = vec![beta.clone(), alpha.clone()];
        harness.app.pastes = harness.app.all_pastes.clone().into();
        harness.app.selected_id = Some("alpha".to_string());

        let mut updated = Paste::new("updated body".to_string(), "Alpha".to_string());
        updated.id = "alpha".to_string();
        updated.updated_at = newest;

        match event {
            SaveEventKind::Metadata => {
                harness
                    .app
                    .apply_event(CoreEvent::PasteMetaSaved { paste: updated });
            }
            SaveEventKind::Content => {
                harness
                    .app
                    .apply_event(CoreEvent::PasteSaved { paste: updated });
            }
            SaveEventKind::Restore => {
                harness.app.version_ui.history_restore_in_flight_paste_id = Some("alpha".into());
                harness
                    .app
                    .apply_event(CoreEvent::PasteVersionRestored { paste: updated });
            }
        }

        assert_eq!(
            harness
                .app
                .all_pastes
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "beta"],
            "canonical cache should stay newest-first after authoritative update"
        );
        assert_eq!(
            harness
                .app
                .pastes
                .iter()
                .map(|item| item.id.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha", "beta"],
            "visible sidebar should reflect newest-first order without a later refresh"
        );
    }
}

#[test]
fn metadata_save_ack_updates_visible_search_row_before_backend_redispatch() {
    let mut harness = make_app();
    harness.app.search_query = "alpha".to_string();
    harness.app.search_last_sent = "alpha".to_string();
    harness.app.pastes = vec![test_summary("alpha", "Alpha", Some("rust"), 7)].into();
    harness.app.all_pastes = harness.app.pastes.clone();

    let mut saved = Paste::new("updated body".to_string(), "Alpha-renamed".to_string());
    saved.id = "alpha".to_string();
    harness
        .app
        .apply_event(CoreEvent::PasteMetaSaved { paste: saved });

    assert_eq!(harness.app.pastes.len(), 1);
    assert_eq!(harness.app.pastes[0].name, "Alpha-renamed");
    assert!(
        harness.app.search_last_sent.is_empty(),
        "metadata save should still force backend search redispatch"
    );
}

#[test]
fn metadata_save_error_preserves_dirty_state_and_clears_in_flight() {
    let mut harness = make_app();
    harness.app.metadata_dirty = true;
    harness.app.edit_name = "Will Retry".to_string();
    harness.app.save_metadata_now();
    let _ = recv_cmd(&harness.cmd_rx);

    harness.app.apply_event(CoreEvent::Error {
        source: CoreErrorSource::SaveMetadata,
        message: "disk full".to_string(),
    });

    assert!(harness.app.metadata_dirty);
    assert!(!harness.app.metadata_save_in_flight);
    assert_eq!(
        harness
            .app
            .status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("Metadata save failed: disk full")
    );
}

#[test]
fn content_save_error_does_not_clear_metadata_in_flight() {
    let mut harness = make_app();
    harness.app.metadata_dirty = true;
    harness.app.edit_name = "Will Persist".to_string();
    harness.app.save_metadata_now();
    let _ = recv_cmd(&harness.cmd_rx);

    set_active_content(&mut harness.app, "edited-content");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.last_edit_at =
        Some(Instant::now() - harness.app.autosave_delay - Duration::from_millis(5));
    harness.app.maybe_autosave();
    let _ = recv_cmd(&harness.cmd_rx);
    assert!(harness.app.metadata_save_in_flight);
    assert!(harness.app.save_in_flight);

    harness.app.apply_event(CoreEvent::Error {
        source: CoreErrorSource::SaveContent,
        message: "Update failed: disk full".to_string(),
    });

    assert!(harness.app.metadata_save_in_flight);
    assert!(harness.app.metadata_dirty);
    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));
    assert!(!harness.app.save_in_flight);
    assert_eq!(
        harness
            .app
            .status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("Update failed: disk full")
    );
}

#[test]
fn save_and_autosave_emit_update_commands_at_expected_times() {
    let mut harness = make_app();
    set_active_content(&mut harness.app, "manual-save");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.save_in_flight = false;
    harness.app.save_now();

    assert!(matches!(harness.app.save_status, SaveStatus::Saving));
    assert!(harness.app.save_in_flight);
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::UpdatePasteVirtual { id, content, .. } => {
            assert_eq!(id, "alpha");
            assert_eq!(content.to_string(), "manual-save");
        }
        other => panic!("unexpected command: {:?}", other),
    }

    harness.app.save_in_flight = false;
    harness.app.save_status = SaveStatus::Dirty;
    set_active_content(&mut harness.app, "auto-save");
    harness.app.last_edit_at = Some(Instant::now());
    harness.app.maybe_autosave();
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));

    harness.app.last_edit_at =
        Some(Instant::now() - harness.app.autosave_delay - Duration::from_millis(5));
    harness.app.maybe_autosave();
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::UpdatePasteVirtual { id, content, .. } => {
            assert_eq!(id, "alpha");
            assert_eq!(content.to_string(), "auto-save");
        }
        other => panic!("unexpected command: {:?}", other),
    }

    let auto_save_len = harness.app.virtual_editor_buffer.len_chars();
    harness
        .app
        .virtual_editor_buffer
        .replace_char_range(0..auto_save_len, "edited-during-save");
    harness.app.mark_dirty();
    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));
    assert!(harness.app.last_edit_at.is_some());

    let mut saved = Paste::new("auto-save".to_string(), "Alpha".to_string());
    saved.id = "alpha".to_string();
    harness
        .app
        .apply_event(CoreEvent::PasteSaved { paste: saved });

    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));
    assert!(!harness.app.save_in_flight);
    assert!(harness.app.last_edit_at.is_some());
    assert_eq!(harness.app.active_snapshot(), "edited-during-save");
}

#[test]
fn virtual_editor_autosave_dispatches_rope_snapshot_command() {
    let mut harness = make_app();
    harness.app.virtual_editor_buffer.reset("virtual-content");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.save_in_flight = false;
    harness.app.last_edit_at =
        Some(Instant::now() - harness.app.autosave_delay - Duration::from_millis(5));

    harness.app.maybe_autosave();
    assert!(matches!(harness.app.save_status, SaveStatus::Saving));
    assert!(harness.app.save_in_flight);
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::UpdatePasteVirtual { id, content, .. } => {
            assert_eq!(id, "alpha");
            assert_eq!(content.to_string(), "virtual-content");
        }
        other => panic!("unexpected command: {:?}", other),
    }
}

#[test]
fn autosave_preserves_text_displaced_by_ime_preedit() {
    let mut harness = make_app();
    let app = &mut harness.app;
    app.reset_virtual_editor("a日本b");
    app.virtual_editor_state.set_cursor(1, 4);
    app.virtual_editor_state.move_cursor(3, 4, true);
    let result = app.apply_virtual_commands(
        &egui::Context::default(),
        &[VirtualInputCommand::ImePreedit("に".to_string())],
    );
    assert!(result.changed);
    app.mark_dirty();
    app.last_edit_at = Some(Instant::now() - app.autosave_delay);
    app.maybe_autosave();
    let CoreCmd::UpdatePasteVirtual { content, .. } = recv_cmd(&harness.cmd_rx) else {
        panic!("expected autosave");
    };
    assert_eq!(content.to_string(), "a日本b");
    assert_eq!(app.active_snapshot(), "aにb");
}

#[test]
fn nav_probe_seed_blocks_content_save_dispatch() {
    let _lock = env_lock().lock().expect("env lock");
    let log_dir = TempDir::new().expect("nav probe temp dir");
    let log_path = log_dir.path().join("probe.jsonl");
    let _log = EnvGuard::set(
        "LOCALPASTE_NAV_PROBE_LOG",
        log_path.to_str().expect("utf-8 log path"),
    );
    let mut harness = make_app();
    harness.app.nav_probe = nav_probe::NavProbe::from_env();
    assert!(harness.app.nav_probe.is_some());
    harness.app.selected_id = Some(NAV_PROBE_PASTE_ID.to_string());
    set_active_content(&mut harness.app, "probe dirty content");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.last_edit_at =
        Some(Instant::now() - harness.app.autosave_delay - Duration::from_millis(5));

    harness.app.maybe_autosave();
    assert!(!harness.app.save_in_flight);
    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));

    harness.app.save_now();
    assert!(!harness.app.save_in_flight);
    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn virtual_save_ack_without_revision_keeps_dirty_state_when_buffer_diverged() {
    let mut harness = make_app();
    harness.app.virtual_editor_buffer.reset("local-newer");
    harness.app.save_status = SaveStatus::Saving;
    harness.app.save_in_flight = true;
    harness.app.save_request_revision = None;
    harness.app.last_edit_at = Some(Instant::now());

    let mut saved = Paste::new("server-older".to_string(), "Alpha".to_string());
    saved.id = "alpha".to_string();
    harness
        .app
        .apply_event(CoreEvent::PasteSaved { paste: saved });

    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));
    assert!(!harness.app.save_in_flight);
    assert!(harness.app.last_edit_at.is_some());
    assert_eq!(harness.app.virtual_editor_buffer.to_string(), "local-newer");
}

#[test]
fn real_backend_virtual_save_error_updates_ui_state() {
    let mut harness = make_app();
    let dir = TempDir::new().expect("temp dir");
    let db_path = dir.path().join("db");
    let db = Database::new(db_path.to_str().expect("db path")).expect("db");
    harness.app.backend = crate::backend::spawn_backend(db, 8);
    harness.app.virtual_editor_buffer.reset("123456789");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.save_in_flight = false;
    harness.app.last_edit_at =
        Some(Instant::now() - harness.app.autosave_delay - Duration::from_millis(5));

    harness.app.maybe_autosave();
    assert!(harness.app.save_in_flight);
    assert!(matches!(harness.app.save_status, SaveStatus::Saving));

    let event = harness
        .app
        .backend
        .evt_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("expected backend error event");
    match &event {
        CoreEvent::Error { source, message } => {
            assert_eq!(*source, CoreErrorSource::SaveContent);
            assert!(message.contains("maximum of 8 bytes"));
        }
        other => panic!("unexpected event: {:?}", other),
    }

    harness.app.apply_event(event);
    assert!(matches!(harness.app.save_status, SaveStatus::Dirty));
    assert!(!harness.app.save_in_flight);
    assert!(harness.app.save_request_revision.is_none());
    assert_eq!(
        harness
            .app
            .status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("Paste size exceeds maximum of 8 bytes")
    );
}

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
    assert!(app.locks.begin_mutation(&id).is_err());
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
fn metadata_ack_outcomes_depend_on_local_draft_divergence() {
    struct MetadataAckCase<'a> {
        initial_name: &'a str,
        initial_language: Option<&'a str>,
        initial_tags_csv: &'a str,
        local_name_after_dispatch: Option<&'a str>,
        local_tags_after_dispatch: Option<&'a str>,
        ack_name: &'a str,
        ack_language: Option<&'a str>,
        ack_tags: &'a [&'a str],
        expect_dirty: bool,
        expected_edit_name: &'a str,
        expected_edit_tags: &'a str,
        expected_selected_name: &'a str,
    }

    let cases = [
        MetadataAckCase {
            initial_name: "Initial Name",
            initial_language: Some("python"),
            initial_tags_csv: "alpha,beta",
            local_name_after_dispatch: Some("Locally Newer Name"),
            local_tags_after_dispatch: Some("alpha,beta,gamma"),
            ack_name: "Initial Name",
            ack_language: Some("python"),
            ack_tags: &["alpha", "beta"],
            expect_dirty: true,
            expected_edit_name: "Locally Newer Name",
            expected_edit_tags: "alpha,beta,gamma",
            expected_selected_name: "Initial Name",
        },
        MetadataAckCase {
            initial_name: "Acked",
            initial_language: Some("rust"),
            initial_tags_csv: "one,two",
            local_name_after_dispatch: None,
            local_tags_after_dispatch: None,
            ack_name: "Acked",
            ack_language: Some("rust"),
            ack_tags: &["one", "two"],
            expect_dirty: false,
            expected_edit_name: "Acked",
            expected_edit_tags: "one, two",
            expected_selected_name: "Acked",
        },
    ];

    for case in cases {
        let mut harness = make_app();
        harness.app.metadata_dirty = true;
        harness.app.edit_name = case.initial_name.to_string();
        harness.app.edit_language = case.initial_language.map(str::to_string);
        harness.app.edit_language_is_manual = case.initial_language.is_some();
        harness.app.edit_tags = case.initial_tags_csv.to_string();
        harness.app.save_metadata_now();
        let _ = recv_cmd(&harness.cmd_rx);
        assert!(harness.app.metadata_save_in_flight);

        if let Some(local_name) = case.local_name_after_dispatch {
            harness.app.edit_name = local_name.to_string();
        }
        if let Some(local_tags) = case.local_tags_after_dispatch {
            harness.app.edit_tags = local_tags.to_string();
        }
        if case.local_name_after_dispatch.is_some() || case.local_tags_after_dispatch.is_some() {
            harness.app.metadata_dirty = true;
        }

        let mut ack = Paste::new("content".to_string(), case.ack_name.to_string());
        ack.id = "alpha".to_string();
        ack.language = case.ack_language.map(str::to_string);
        ack.language_is_manual = case.ack_language.is_some();
        ack.tags = case.ack_tags.iter().map(|tag| (*tag).to_string()).collect();
        harness
            .app
            .apply_event(CoreEvent::PasteMetaSaved { paste: ack });

        assert_eq!(harness.app.metadata_dirty, case.expect_dirty);
        assert!(!harness.app.metadata_save_in_flight);
        assert!(harness.app.metadata_save_request.is_none());
        assert_eq!(harness.app.edit_name, case.expected_edit_name);
        assert_eq!(harness.app.edit_tags, case.expected_edit_tags);
        assert_eq!(
            harness
                .app
                .selected_paste
                .as_ref()
                .map(|paste| paste.name.as_str()),
            Some(case.expected_selected_name)
        );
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
        let _mutation_guard = locks.begin_mutation("beta").expect("start mutation guard");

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

#[test]
fn save_dispatch_send_failure_restores_dirty_state_for_manual_and_autosave_paths() {
    struct SaveFailureCase<'a> {
        content: &'a str,
        trigger_autosave: bool,
        expected_status: &'a str,
    }

    let cases = [
        SaveFailureCase {
            content: "manual-save",
            trigger_autosave: false,
            expected_status: "Save failed: backend unavailable.",
        },
        SaveFailureCase {
            content: "auto-save",
            trigger_autosave: true,
            expected_status: "Autosave failed: backend unavailable.",
        },
    ];

    for case in cases {
        let TestHarness {
            _dir: _guard,
            _highlight_requests,
            mut app,
            cmd_rx,
        } = make_app();
        drop(cmd_rx);

        set_active_content(&mut app, case.content);
        app.save_status = SaveStatus::Dirty;
        app.save_in_flight = false;

        if case.trigger_autosave {
            app.last_edit_at = Some(Instant::now() - app.autosave_delay - Duration::from_millis(5));
            app.maybe_autosave();
        } else {
            app.save_now();
        }

        assert!(matches!(app.save_status, SaveStatus::Dirty));
        assert!(!app.save_in_flight);
        assert!(app.last_edit_at.is_some());
        assert_eq!(
            app.status.as_ref().map(|status| status.text.as_str()),
            Some(case.expected_status)
        );
    }
}
