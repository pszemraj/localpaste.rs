//! Command palette availability across asynchronous selection loads.

use super::*;

#[test]
fn command_palette_has_toolbar_actions_and_never_dispatches_paste_search() {
    let mut harness = make_app();
    let ctx = egui::Context::default();
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![command_key_event(egui::Key::K)],
    );
    assert!(harness.app.command_palette_open);
    for query in [
        "Export",
        "Duplicate",
        "Copy",
        "Copy link",
        "Find",
        "Properties",
        "History",
        "Diff",
    ] {
        harness.app.command_palette_query = query.into();
        assert!(
            !harness.app.command_palette_actions().is_empty(),
            "missing {query}"
        );
    }
    harness.app.command_palette_query.clear();
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![egui::Event::Text("body-only-needle".into())],
    );
    assert_eq!(harness.app.command_palette_query, "body-only-needle");
    assert!(harness.app.command_palette_actions().is_empty());
    assert!(harness.cmd_rx.try_recv().is_err());

    // A selection id precedes its body load; the empty replacement buffer is
    // never a valid source for Duplicate.
    assert!(harness.app.select_paste("picked".into()));
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::GetPaste { .. }
    ));
    assert!(harness.app.selected_paste.is_none());
    harness.app.command_palette_query = "Duplicate".into();
    assert!(harness.app.command_palette_actions().is_empty());
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    assert!(harness.cmd_rx.try_recv().is_err());
    assert!(harness.app.command_palette_open);
    let mut paste = Paste::new("loaded body".into(), "Picked".into());
    paste.id = "picked".into();
    harness.app.apply_event(CoreEvent::PasteLoaded {
        paste,
        selection_epoch: harness.app.active_buffer_epoch,
    });
    assert_eq!(harness.app.command_palette_actions().len(), 1);
    set_active_content(&mut harness.app, "unsaved body");
    harness.app.save_status = SaveStatus::Dirty;
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    assert!(
        matches!(recv_cmd(&harness.cmd_rx), CoreCmd::CreatePaste { content, .. } if content == "unsaved body")
    );
    assert!(!harness.app.command_palette_open);
}

#[test]
fn palette_save_follows_the_highlighted_command_when_duplicate_appears() {
    let (mut h, _tx) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut h.app;
    app.select_paste("picked".into());
    let _ = recv_cmd(&h.cmd_rx);
    run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::K)]);
    let index = app
        .command_palette_actions()
        .iter()
        .position(|item| item.label == "Save now")
        .unwrap();
    for _ in 0..index {
        run_discovery_frame_once(
            app,
            &ctx,
            vec![key_event(egui::Key::ArrowDown, egui::Modifiers::NONE)],
        );
    }
    assert_eq!(app.command_palette_selected, index);
    let mut paste = Paste::new("draft".into(), "Picked".into());
    paste.id = "picked".into();
    app.apply_event(CoreEvent::PasteLoaded {
        paste,
        selection_epoch: app.active_buffer_epoch,
    });
    app.mark_dirty();
    run_discovery_frame_once(
        app,
        &ctx,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual{id,..} if id == "picked"));
    assert!(app.confirmation.is_none());
}

#[test]
fn backup_palette_available_without_a_selection_and_waits_for_saves() {
    let mut harness = make_app();
    let app = &mut harness.app;
    app.clear_selection();
    app.command_palette_query = "backup".into();
    let labels: Vec<_> = app
        .command_palette_actions()
        .into_iter()
        .map(|item| item.label)
        .collect();
    assert_eq!(labels, ["Backup database", "Open backup location"]);

    for (status, metadata_dirty, saving) in [
        (SaveStatus::Dirty, false, false),
        (SaveStatus::Saved, true, false),
        (SaveStatus::Saving, false, true),
    ] {
        app.save_status = status;
        app.metadata_dirty = metadata_dirty;
        app.metadata_save_in_flight = saving;
        app.request_database_backup();
        assert!(!app.backup_pending);
        assert!(harness.cmd_rx.is_empty());
        assert!(app.status.as_ref().is_some_and(|status| status.alert));
    }

    app.save_status = SaveStatus::Saved;
    app.metadata_save_in_flight = false;
    app.request_database_backup();
    assert!(matches!(recv_cmd(&harness.cmd_rx), CoreCmd::BackupDatabase));
    assert!(app.backup_pending);
    app.request_database_backup();
    assert!(harness.cmd_rx.is_empty());
    app.apply_event(CoreEvent::DatabaseBackupFinished {
        result: Ok("finished.redb".into()),
    });
    assert!(!app.backup_pending);
    assert_eq!(
        app.status.as_ref().expect("success status").text,
        "Backup saved to finished.redb"
    );

    app.open_backup_location();
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::OpenBackupLocation
    ));
}

#[test]
fn backup_failure_and_backend_disconnect_clear_the_pending_request() {
    let mut harness = make_app();
    let app = &mut harness.app;
    app.request_database_backup();
    app.apply_event(CoreEvent::DatabaseBackupFinished {
        result: Err("write failed".into()),
    });
    assert!(!app.backup_pending);
    assert_eq!(
        app.status.as_ref().expect("failure status").text,
        "Backup failed: write failed"
    );
    app.request_database_backup();
    assert!(app.backup_pending);
    app.handle_backend_event_channel_disconnected();
    assert!(!app.backup_pending);
    assert_eq!(
        app.status.as_ref().expect("failure status").text,
        "Backup failed: backend unavailable"
    );
}
