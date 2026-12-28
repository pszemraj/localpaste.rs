//! State/event flow tests for basic app selection, status, and toast behavior.

use super::*;
use localpaste_core::env::{env_lock, EnvGuard};

#[test]
fn nav_probe_clear_selection_waits_for_loaded_rows_and_runs_once() {
    let _lock = env_lock().lock().expect("env lock");
    let _setup = EnvGuard::set("LOCALPASTE_NAV_PROBE_CLEAR_SELECTION", "1");
    let _disabled = EnvGuard::set("LOCALPASTE_NAV_PROBE_LOG", "");
    assert!(nav_probe::NavProbe::from_env().is_none());

    let log_dir = TempDir::new().expect("probe temp dir");
    let log_path = log_dir.path().join("probe.ndjson");
    let _enabled = EnvGuard::set("LOCALPASTE_NAV_PROBE_LOG", log_path.to_str().unwrap());
    let mut harness = make_app();
    harness.app.nav_probe = nav_probe::NavProbe::from_env();
    assert!(harness.app.nav_probe.is_some());
    let ctx = egui::Context::default();
    let rows = std::mem::take(&mut harness.app.pastes);
    harness.app.nav_probe_begin_frame(&ctx);
    assert!(harness.app.selected_paste.is_some());
    harness.app.pastes = rows;
    let loaded = harness.app.selected_paste.take();
    harness.app.nav_probe_begin_frame(&ctx);
    assert!(harness.app.selected_id.is_some());
    harness.app.selected_paste = loaded.clone();
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.nav_probe_begin_frame(&ctx);
    assert!(harness.app.selected_paste.is_some());
    harness.app.save_status = SaveStatus::Saved;
    harness
        .app
        .locks
        .acquire("alpha", &harness.app.lock_owner_id)
        .unwrap();

    harness.app.nav_probe_begin_frame(&ctx);

    assert!(harness.app.selected_id.is_none());
    assert!(harness.app.selected_paste.is_none());
    assert_eq!(harness.app.active_snapshot(), "");
    assert_eq!(harness.app.pastes[0].id, "alpha");
    assert!(!harness.app.locks.is_locked("alpha").unwrap());
    harness.app.selected_id = Some("alpha".into());
    harness.app.selected_paste = loaded;
    harness.app.nav_probe_begin_frame(&ctx);
    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert!(harness.app.selected_paste.is_some());
}

fn assert_delete_send_failure_keeps_lock_and_status(
    delete_action: impl FnOnce(&mut crate::app::LocalPasteApp),
) {
    let TestHarness {
        _dir: _guard,
        _highlight_requests,
        mut app,
        cmd_rx,
    } = make_app();
    app.locks
        .acquire("alpha", &app.lock_owner_id)
        .expect("acquire alpha lock");
    drop(cmd_rx);

    delete_action(&mut app);

    assert!(app.locks.is_locked("alpha").expect("is_locked"));
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("Delete failed: backend unavailable.")
    );
}

#[test]
fn paste_missing_updates_selection_and_list_matrix() {
    enum MissingCase {
        Selected,
        NonSelected,
    }

    for case in [MissingCase::Selected, MissingCase::NonSelected] {
        let mut harness = make_app();
        harness.app.pending_copy_action = Some(PaletteCopyAction::Raw("copy-target".into()));
        match case {
            MissingCase::Selected => {
                harness.app.apply_event(CoreEvent::PasteMissing {
                    id: "alpha".to_string(),
                });

                assert!(harness.app.pastes.is_empty());
                assert!(harness.app.selected_id.is_none());
                assert!(harness.app.selected_paste.is_none());
                assert_eq!(harness.app.active_text_chars(), 0);
                assert!(harness.app.status.is_some());
            }
            MissingCase::NonSelected => {
                harness
                    .app
                    .pastes
                    .push(test_summary("beta", "Beta", None, 4));

                harness.app.apply_event(CoreEvent::PasteMissing {
                    id: "beta".to_string(),
                });

                assert_eq!(harness.app.pastes.len(), 1);
                assert_eq!(harness.app.pastes[0].id, "alpha");
                assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
                assert!(harness.app.selected_paste.is_some());
            }
        }
        assert!(matches!(
            harness.app.pending_copy_action,
            Some(PaletteCopyAction::Raw(ref id)) if id == "copy-target"
        ));
    }
}

#[test]
fn paste_load_failed_updates_lock_and_selection_matrix() {
    enum LoadFailedCase {
        Selected,
        Stale,
    }

    for case in [LoadFailedCase::Selected, LoadFailedCase::Stale] {
        let mut harness = make_app();
        harness.app.pending_copy_action = Some(PaletteCopyAction::Raw("copy-target".into()));
        match case {
            LoadFailedCase::Selected => {
                harness
                    .app
                    .locks
                    .acquire("alpha", &harness.app.lock_owner_id)
                    .expect("acquire alpha lock");
                harness.app.apply_event(CoreEvent::PasteLoadFailed {
                    selection_epoch: harness.app.active_buffer_epoch,
                    id: "alpha".to_string(),
                    message: "Get failed: injected".to_string(),
                });

                assert!(
                    !harness.app.locks.is_locked("alpha").expect("is_locked"),
                    "selected paste lock should be released on load failure"
                );
                assert!(harness.app.selected_id.is_none());
                assert!(harness.app.selected_paste.is_none());
                assert_eq!(
                    harness
                        .app
                        .status
                        .as_ref()
                        .map(|status| status.text.as_str()),
                    Some("Get failed: injected")
                );
            }
            LoadFailedCase::Stale => {
                harness.app.selected_id = Some("beta".to_string());
                harness.app.selected_paste =
                    Some(Paste::new("beta".to_string(), "Beta".to_string()));
                harness
                    .app
                    .locks
                    .acquire("beta", &harness.app.lock_owner_id)
                    .expect("acquire beta lock");
                harness.app.apply_event(CoreEvent::PasteLoadFailed {
                    selection_epoch: harness.app.active_buffer_epoch,
                    id: "alpha".to_string(),
                    message: "Get failed: stale".to_string(),
                });

                assert!(
                    harness.app.locks.is_locked("beta").expect("is_locked"),
                    "stale load failure should not unlock current selection"
                );
                assert_eq!(harness.app.selected_id.as_deref(), Some("beta"));
                assert_eq!(
                    harness
                        .app
                        .status
                        .as_ref()
                        .map(|status| status.text.as_str()),
                    None
                );
            }
        }
        assert!(matches!(
            harness.app.pending_copy_action,
            Some(PaletteCopyAction::Raw(ref id)) if id == "copy-target"
        ));
    }
}

fn pressed_key(key: eframe::egui::Key) -> eframe::egui::Event {
    eframe::egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: eframe::egui::Modifiers::NONE,
    }
}

fn output_has_visible_true(output: &eframe::egui::FullOutput) -> bool {
    output.viewport_output.values().any(|viewport| {
        viewport
            .commands
            .iter()
            .any(|command| matches!(command, eframe::egui::ViewportCommand::Visible(true)))
    })
}

fn shortcut_raw_input(key: egui::Key, modifiers: egui::Modifiers) -> egui::RawInput {
    egui::RawInput {
        events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
            .chain(vec![key_event(key, modifiers)])
            .collect(),
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 900.0),
        )),
        ..Default::default()
    }
}

fn primary_command_shift_modifiers() -> egui::Modifiers {
    let mut modifiers = primary_command_modifiers();
    modifiers.shift = true;
    modifiers
}

#[test]
fn runtime_shortcuts_drive_full_update_state_and_commands() {
    let mut help = make_app();
    let ctx = egui::Context::default();
    run_full_update_with_input(
        &mut help.app,
        &ctx,
        shortcut_raw_input(egui::Key::F1, egui::Modifiers::default()),
    );
    assert!(help.app.shortcut_help_open);
    run_full_update_with_input(
        &mut help.app,
        &ctx,
        shortcut_raw_input(egui::Key::F1, egui::Modifiers::default()),
    );
    assert!(!help.app.shortcut_help_open);

    let mut palette = make_app();
    palette.app.command_palette_query = "stale".to_string();
    palette.app.command_palette_selected = 4;
    palette.app.paste_picker_query = "needle".to_string();
    palette.app.paste_picker_scope = SearchScope::Body;
    palette
        .app
        .palette_search_results
        .push(test_summary("beta", "Beta", None, 4));
    run_full_update_with_input(
        &mut palette.app,
        &egui::Context::default(),
        shortcut_raw_input(egui::Key::P, primary_command_shift_modifiers()),
    );
    assert!(palette.app.command_palette_open);
    assert!(palette.app.command_palette_query.is_empty());
    assert_eq!(palette.app.command_palette_selected, 0);
    assert!(palette.app.palette_search_results.is_empty());
    assert_eq!(palette.app.paste_picker_query, "needle");
    assert_eq!(palette.app.paste_picker_scope, SearchScope::Body);

    let mut legacy_palette = make_app();
    run_full_update_with_input(
        &mut legacy_palette.app,
        &egui::Context::default(),
        shortcut_raw_input(egui::Key::K, primary_command_modifiers()),
    );
    assert!(legacy_palette.app.command_palette_open);

    let mut properties = make_app();
    run_full_update_with_input(
        &mut properties.app,
        &egui::Context::default(),
        shortcut_raw_input(egui::Key::I, primary_command_modifiers()),
    );
    assert!(properties.app.properties_drawer_open);

    let mut search = make_app();
    let ctx = egui::Context::default();
    run_full_update_with_input(
        &mut search.app,
        &ctx,
        shortcut_raw_input(egui::Key::F, primary_command_modifiers()),
    );
    assert!(
        ctx.memory(|memory| memory.has_focus(egui::Id::new(SEARCH_INPUT_ID))),
        "Ctrl/Cmd+F should focus the rendered sidebar search input"
    );

    let mut new_paste = make_app();
    run_full_update_with_input(
        &mut new_paste.app,
        &egui::Context::default(),
        shortcut_raw_input(egui::Key::N, primary_command_modifiers()),
    );
    match recv_cmd(&new_paste.cmd_rx) {
        CoreCmd::CreatePaste { content, .. } => assert!(content.is_empty()),
        other => panic!("expected new-paste command, got {:?}", other),
    }

    let mut save = make_app();
    set_active_content(&mut save.app, "shortcut saved");
    save.app.save_status = SaveStatus::Dirty;
    save.app.metadata_dirty = true;
    save.app.edit_name = "Shortcut Saved".to_string();
    save.app.edit_tags = "shortcut, dispatch".to_string();
    run_full_update_with_input(
        &mut save.app,
        &egui::Context::default(),
        shortcut_raw_input(egui::Key::S, primary_command_modifiers()),
    );
    match recv_cmd(&save.cmd_rx) {
        CoreCmd::UpdatePasteVirtual { id, content, .. } => {
            assert_eq!(id, "alpha");
            assert_eq!(content.to_string(), "shortcut saved");
        }
        other => panic!("expected shortcut content save command, got {:?}", other),
    }
    match recv_cmd(&save.cmd_rx) {
        CoreCmd::UpdatePasteMeta { id, name, tags, .. } => {
            assert_eq!(id, "alpha");
            assert_eq!(name.as_deref(), Some("Shortcut Saved"));
            assert_eq!(
                tags,
                Some(vec!["shortcut".to_string(), "dispatch".to_string()])
            );
        }
        other => panic!("expected shortcut metadata save command, got {:?}", other),
    }

    let mut delete = make_app();
    run_full_update_with_input(
        &mut delete.app,
        &egui::Context::default(),
        shortcut_raw_input(egui::Key::Delete, primary_command_modifiers()),
    );
    match recv_cmd(&delete.cmd_rx) {
        CoreCmd::DeletePaste { id } => assert_eq!(id, "alpha"),
        other => panic!("expected delete shortcut command, got {:?}", other),
    }
}

#[test]
fn shortcut_help_closes_on_escape() {
    let mut harness = make_app();
    harness.app.shortcut_help_open = true;
    let ctx = eframe::egui::Context::default();

    let _ = run_ui(
        &ctx,
        eframe::egui::RawInput {
            events: vec![pressed_key(eframe::egui::Key::Escape)],
            ..Default::default()
        },
        |ui| {
            let ctx = &ui.ctx().clone();

            harness.app.render_shortcut_help(ctx);
        },
    );

    assert!(
        !harness.app.shortcut_help_open,
        "shortcut help should dismiss on Escape"
    );
}

#[test]
fn first_full_update_reveals_hidden_window_once() {
    let mut harness = make_app();
    let ctx = eframe::egui::Context::default();
    harness.app.ensure_style(&ctx);

    let mut frame = eframe::Frame::_new_kittest();
    let first_output = run_ui(&ctx, eframe::egui::RawInput::default(), |ui| {
        let ctx = &ui.ctx().clone();

        eframe::App::logic(&mut harness.app, ctx, &mut frame);
        eframe::App::ui(&mut harness.app, ui, &mut frame);
    });

    assert!(harness.app.window_shown_once);
    assert!(
        output_has_visible_true(&first_output),
        "first update should reveal the initially hidden native window"
    );

    let second_output = run_ui(&ctx, eframe::egui::RawInput::default(), |ui| {
        let ctx = &ui.ctx().clone();

        eframe::App::logic(&mut harness.app, ctx, &mut frame);
        eframe::App::ui(&mut harness.app, ui, &mut frame);
    });

    assert!(
        !output_has_visible_true(&second_output),
        "subsequent updates should not keep emitting viewport reveal commands"
    );
}

#[test]
fn history_modal_closes_on_escape() {
    let mut harness = make_app();
    harness.app.version_ui.history_modal_open = true;
    let ctx = eframe::egui::Context::default();

    let _ = run_ui(
        &ctx,
        eframe::egui::RawInput {
            events: vec![pressed_key(eframe::egui::Key::Escape)],
            ..Default::default()
        },
        |ui| {
            let ctx = &ui.ctx().clone();

            harness.app.render_history_modal(ctx);
        },
    );

    assert!(
        !harness.app.version_ui.history_modal_open,
        "history modal should dismiss on Escape"
    );
}

#[test]
fn history_working_copy_caption_is_accurate_for_saved_and_dirty_pastes() {
    for status in [SaveStatus::Saved, SaveStatus::Dirty] {
        let mut harness = make_app();
        harness.app.open_history_modal();
        assert!(harness.app.version_ui.history_modal_open);
        harness.app.save_status = status;
        assert_eq!(harness.app.version_ui.history_selected_index, 0);

        let ctx = eframe::egui::Context::default();
        let _ = run_full_update_with_input(&mut harness.app, &ctx, Default::default());
        let output = run_full_update_with_input(&mut harness.app, &ctx, Default::default());
        let texts = output
            .shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                eframe::egui::Shape::Text(text) => Some(text.galley.job.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(
            texts.contains(&"Current editor contents"),
            "{status:?}: caption missing from {texts:?}"
        );
        assert!(
            !texts.contains(&"Current unsaved editor view"),
            "{status:?}: the working copy is not necessarily unsaved"
        );
    }
}

#[test]
fn history_modal_headless_render_handles_long_inline_snapshot_band() {
    let mut harness = make_app();
    let long_snapshot = (0..180)
        .map(|idx| format!("line {idx}: long inline history preview"))
        .collect::<Vec<_>>()
        .join("\n");
    let now = chrono::Utc::now();
    harness.app.version_ui.history_modal_open = true;
    harness.app.version_ui.history_versions = vec![localpaste_core::models::paste::VersionMeta {
        version_id_ms: 42,
        created_at: now,
        content_hash: "history-hash".to_string(),
        len: long_snapshot.len(),
        language: Some("text".to_string()),
        language_is_manual: false,
    }];
    harness.app.version_ui.history_selected_index = 1;
    harness.app.version_ui.history_snapshot =
        Some(localpaste_core::models::paste::VersionSnapshot {
            paste_id: "alpha".to_string(),
            version_id_ms: 42,
            created_at: now,
            content_hash: "history-hash".to_string(),
            len: long_snapshot.len(),
            language: Some("text".to_string()),
            language_is_manual: false,
            content: long_snapshot.clone(),
        });

    let ctx = eframe::egui::Context::default();
    let output = run_ui(
        &ctx,
        eframe::egui::RawInput {
            screen_rect: Some(eframe::egui::Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                eframe::egui::Vec2::new(640.0, 360.0),
            )),
            ..Default::default()
        },
        |ui| {
            let ctx = &ui.ctx().clone();

            harness.app.render_history_modal(ctx);
        },
    );

    assert!(harness.app.version_ui.history_modal_open);
    assert_eq!(harness.app.version_ui.history_preview_text, long_snapshot);
    assert!(
        !output.shapes.is_empty(),
        "headless modal render should produce paint output for the long inline snapshot"
    );
}

#[test]
fn delete_actions_keep_lock_until_delete_event_matrix() {
    enum DeleteAction {
        Selected,
        Palette,
    }

    for action in [DeleteAction::Selected, DeleteAction::Palette] {
        let mut harness = make_app();
        harness
            .app
            .locks
            .acquire("alpha", &harness.app.lock_owner_id)
            .expect("acquire alpha lock");
        assert!(harness.app.locks.is_locked("alpha").expect("is_locked"));

        match action {
            DeleteAction::Selected => harness.app.delete_selected(),
            DeleteAction::Palette => harness
                .app
                .send_palette_delete(&egui::Context::default(), "alpha".to_string()),
        }
        assert!(harness.app.locks.is_locked("alpha").expect("is_locked"));

        match recv_cmd(&harness.cmd_rx) {
            CoreCmd::DeletePaste { id } => assert_eq!(id, "alpha"),
            other => panic!("expected delete command, got {:?}", other),
        }

        harness.app.apply_event(CoreEvent::PasteDeleted {
            id: "alpha".to_string(),
            undo_token: Some("undo-alpha".to_string()),
        });
        assert!(!harness.app.locks.is_locked("alpha").expect("is_locked"));
    }
}

#[test]
fn paste_deleted_clears_pending_copy_action_for_deleted_id() {
    let mut harness = make_app();
    harness.app.pending_copy_action = Some(PaletteCopyAction::Raw("alpha".to_string()));

    harness.app.apply_event(CoreEvent::PasteDeleted {
        id: "alpha".to_string(),
        undo_token: Some("undo-alpha".to_string()),
    });

    assert!(harness.app.pending_copy_action.is_none());
}

#[test]
fn paste_restored_selects_restored_paste_and_refreshes_list() {
    let mut harness = make_app();
    let mut restored = Paste::new("restored content".to_string(), "Restored".to_string());
    restored.id = "restored-id".to_string();

    harness.app.apply_event(CoreEvent::PasteRestored {
        paste: restored.clone(),
        undo_token: "undo-restored".to_string(),
    });

    assert_eq!(harness.app.selected_id.as_deref(), Some("restored-id"));
    assert!(harness.app.locks.is_locked(&restored.id).unwrap());
    assert!(harness.app.selected_paste.is_none());
    let CoreCmd::GetPaste {
        id,
        selection_epoch,
    } = recv_cmd(&harness.cmd_rx)
    else {
        panic!("expected a fresh read under the restored paste's lock");
    };
    assert_eq!(id, restored.id);
    restored.content = "updated before the undo acknowledgement".into();
    harness.app.apply_event(CoreEvent::PasteLoaded {
        paste: restored,
        selection_epoch,
    });
    assert_eq!(
        harness
            .app
            .selected_paste
            .as_ref()
            .map(|paste| paste.content.as_str()),
        Some("updated before the undo acknowledgement")
    );
    assert!(harness
        .app
        .all_pastes
        .iter()
        .any(|paste| paste.id == "restored-id"));
    assert_eq!(
        harness
            .app
            .status
            .as_ref()
            .map(|status| status.text.as_str()),
        Some("Restored deleted paste.")
    );
    match harness
        .cmd_rx
        .recv_timeout(Duration::from_millis(200))
        .expect("expected refresh command")
    {
        CoreCmd::ListPastes { .. } => {}
        other => panic!("expected ListPastes refresh, got {:?}", other),
    }
}

#[test]
fn paste_deleted_selects_visible_neighbor_matrix() {
    struct Case {
        visible_ids: &'static [&'static str],
        expected_selected_id: &'static str,
    }

    let cases = [
        Case {
            visible_ids: &["a", "b", "c"],
            expected_selected_id: "c",
        },
        Case {
            visible_ids: &["a", "b"],
            expected_selected_id: "a",
        },
    ];

    for case in cases {
        let mut harness = make_app();
        harness.app.all_pastes = case
            .visible_ids
            .iter()
            .map(|id| test_summary(id, &id.to_ascii_uppercase(), None, 1))
            .collect();
        harness.app.pastes = harness.app.all_pastes.clone().into();
        harness.app.selected_id = Some("b".to_string());

        harness.app.apply_event(CoreEvent::PasteDeleted {
            id: "b".to_string(),
            undo_token: Some("undo-b".to_string()),
        });
        assert_eq!(
            harness.app.selected_id.as_deref(),
            Some(case.expected_selected_id),
            "visible ids: {:?}",
            case.visible_ids
        );
    }
}

#[test]
fn create_new_paste_send_failure_shows_error_status() {
    let TestHarness {
        _dir: _guard,
        _highlight_requests,
        mut app,
        cmd_rx,
    } = make_app();
    drop(cmd_rx);

    app.create_new_paste_with_content("hello".to_string());

    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("Create failed: backend unavailable.")
    );
    assert!(app.all_pastes.len() == 1);
}

#[test]
fn delete_send_failure_keeps_lock_and_shows_error_status_matrix() {
    assert_delete_send_failure_keeps_lock_and_status(|app| app.delete_selected());
    assert_delete_send_failure_keeps_lock_and_status(|app| {
        app.send_palette_delete(&egui::Context::default(), "alpha".to_string())
    });
}

#[test]
fn palette_open_failure_keeps_palette_open() {
    let TestHarness {
        _dir: _guard,
        _highlight_requests,
        mut app,
        cmd_rx,
    } = make_app();
    drop(cmd_rx);

    app.command_palette_open = true;
    app.open_palette_selection("beta".to_string());

    assert!(
        app.command_palette_open,
        "palette should stay open when open action fails"
    );
    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("Get paste failed: backend unavailable.")
    );
}

#[test]
fn palette_copy_send_failure_when_selected_paste_missing_is_cleared() {
    let TestHarness {
        _dir: _guard,
        _highlight_requests,
        mut app,
        cmd_rx,
    } = make_app();
    app.selected_paste = None;
    app.pending_copy_action = None;
    drop(cmd_rx);

    app.queue_palette_copy("alpha".to_string(), false);

    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("Load paste for copy failed: backend unavailable.")
    );
    assert!(app.pending_copy_action.is_none());
}

#[test]
fn palette_copy_success_matrix_uses_expected_content_and_language() {
    struct PaletteCopyCase {
        fenced: bool,
        saved_content: &'static str,
        active_content: &'static str,
        paste_language: Option<&'static str>,
        edit_language: Option<&'static str>,
        expected_clipboard: &'static str,
    }

    let cases = [
        PaletteCopyCase {
            fenced: false,
            saved_content: "content",
            active_content: "content",
            paste_language: None,
            edit_language: None,
            expected_clipboard: "content",
        },
        PaletteCopyCase {
            fenced: true,
            saved_content: "content",
            active_content: "content",
            paste_language: Some("rust"),
            edit_language: None,
            expected_clipboard: "```rust\ncontent\n```",
        },
        PaletteCopyCase {
            fenced: false,
            saved_content: "saved",
            active_content: "unsaved",
            paste_language: Some("rust"),
            edit_language: None,
            expected_clipboard: "unsaved",
        },
        PaletteCopyCase {
            fenced: true,
            saved_content: "saved",
            active_content: "unsaved",
            paste_language: Some("rust"),
            edit_language: Some("python"),
            expected_clipboard: "```python\nunsaved\n```",
        },
    ];

    for case in cases {
        let mut harness = make_app();
        if let Some(paste) = harness.app.selected_paste.as_mut() {
            paste.id = "alpha".to_string();
            paste.content = case.saved_content.to_string();
            paste.language = case.paste_language.map(str::to_string);
        }
        set_active_content(&mut harness.app, case.active_content);
        harness.app.edit_language = case.edit_language.map(str::to_string);
        harness.app.pending_copy_action = None;

        harness
            .app
            .queue_palette_copy("alpha".to_string(), case.fenced);

        assert_eq!(
            harness.app.clipboard_outgoing.as_deref(),
            Some(case.expected_clipboard)
        );
        assert!(harness.app.pending_copy_action.is_none());
    }
}

#[test]
fn palette_copy_send_failure_keeps_active_selection_and_lock() {
    let TestHarness {
        _dir: _guard,
        _highlight_requests,
        mut app,
        cmd_rx,
    } = make_app();
    app.locks
        .acquire("alpha", &app.lock_owner_id)
        .expect("acquire active lock");
    drop(cmd_rx);

    app.queue_palette_copy("beta".to_string(), true);

    assert_eq!(
        app.status.as_ref().map(|status| status.text.as_str()),
        Some("Load paste for copy failed: backend unavailable.")
    );
    assert!(app.pending_copy_action.is_none());
    assert!(
        app.locks.is_locked("alpha").expect("is_locked"),
        "copy dispatch failure must not release the active lock"
    );
    assert!(!app.locks.is_locked("beta").expect("is_locked"));
    assert_eq!(app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(app.active_snapshot(), "content");
    assert!(app.pending_selection_id.is_none());
    assert!(app.picker_selection_pin.is_none());
}

#[test]
fn regaining_window_focus_refreshes_the_list_after_a_debounce() {
    let mut harness = make_app();
    let ctx = egui::Context::default();
    let list_refreshes = |harness: &TestHarness| {
        harness
            .cmd_rx
            .try_iter()
            .filter(|cmd| matches!(cmd, CoreCmd::ListPastes { .. }))
            .count()
    };
    // A refresh stamped ahead of the clock counts as just now for every frame
    // below, however long building the harness or rendering a frame takes.
    let just_refreshed = || Instant::now() + Duration::from_secs(3600);
    harness.app.last_refresh_at = just_refreshed();
    run_full_update(&mut harness.app, &ctx, vec![]);
    let _ = list_refreshes(&harness);

    // A focus return right after a refresh is absorbed by the debounce.
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![egui::Event::WindowFocused(true)],
    );
    assert_eq!(list_refreshes(&harness), 0);

    harness.app.last_refresh_at = Instant::now() - FOCUS_REFRESH_DEBOUNCE;
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![egui::Event::WindowFocused(false)],
    );
    assert_eq!(list_refreshes(&harness), 0, "losing focus does not refresh");

    // The last focus event of a frame decides, so a flap that ends focused refreshes.
    let flap = vec![
        egui::Event::WindowFocused(false),
        egui::Event::WindowFocused(true),
    ];
    let before_refresh = Instant::now();
    run_full_update(&mut harness.app, &ctx, flap.clone());
    assert_eq!(list_refreshes(&harness), 1);
    assert!(
        harness.app.last_refresh_at >= before_refresh,
        "the refresh restarts the debounce"
    );
    harness.app.last_refresh_at = just_refreshed();
    run_full_update(&mut harness.app, &ctx, flap);
    assert_eq!(list_refreshes(&harness), 0, "debounced");
}
