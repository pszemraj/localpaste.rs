//! Replay boundaries for input accepted while an editor target loads.

use super::run_discovery_frame_once as one_frame;
use super::*;

mod controls;

/// Queue text for a newly created paste whose outgoing save has not finished.
fn switch_waiting_for_save(harness: &mut TestHarness, ctx: &egui::Context, text: &str) {
    let app = &mut harness.app;
    app.mark_dirty();
    app.create_new_paste();
    let CoreCmd::CreatePaste { request_id, .. } = recv_cmd(&harness.cmd_rx) else {
        panic!("missing create");
    };
    if !text.is_empty() {
        one_frame(app, ctx, vec![egui::Event::Text(text.into())]);
    }
    let mut new = Paste::new(String::new(), "New".into());
    new.id = "new".into();
    app.apply_event(CoreEvent::PasteCreated {
        request_id: Some(request_id),
        paste: new,
    });
    assert!(
        matches!(recv_cmd(&harness.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha")
    );
}

fn fail_outgoing_save(app: &mut LocalPasteApp) {
    app.apply_event(CoreEvent::Error {
        source: crate::backend::CoreErrorSource::SaveContent,
        message: "save failed".into(),
    });
}

/// Retry the prerequisite save and deliver the resulting load to the intended editor.
fn finish_switch_after_retry(h: &mut TestHarness, ctx: &egui::Context) {
    let app = &mut h.app;
    one_frame(app, ctx, vec![command_key_event(egui::Key::S)]);
    assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha"));
    app.apply_event(CoreEvent::PasteSaved {
        paste: app.selected_paste.clone().unwrap(),
    });
    let CoreCmd::GetPaste {
        id,
        selection_epoch,
    } = recv_cmd(&h.cmd_rx)
    else {
        panic!("missing load after repair");
    };
    assert_eq!(id, "new");
    let mut new = Paste::new(String::new(), "New".into());
    new.id = id;
    app.apply_event(CoreEvent::PasteLoaded {
        paste: new,
        selection_epoch,
    });
}

#[test]
fn busy_new_paste_keeps_typing_that_starts_after_lock_refusal_until_escape() {
    let (mut h, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut h.app;
    app.focus_editor_next = true;
    one_frame(app, &ctx, vec![]);
    app.create_new_paste();
    let CoreCmd::CreatePaste { request_id, .. } = recv_cmd(&h.cmd_rx) else {
        panic!("missing create");
    };
    let paste = Paste::new(String::new(), "New".into());
    let locks = app.locks.clone();
    let mutation = locks.begin_mutation([paste.id.as_str()], None).unwrap();
    app.apply_event(CoreEvent::PasteCreated {
        request_id: Some(request_id),
        paste,
    });
    drop(mutation);
    // The API refresh can arrive before the first keystroke. Only the
    // user's retry should transfer the editor and release the original lock.
    app.apply_event(CoreEvent::PasteList { items: vec![] });
    assert_eq!(app.selected_id.as_deref(), Some("alpha"));
    one_frame(app, &ctx, vec![egui::Event::Text("target".into())]);
    assert!(app.repair_has_queued_input());
    assert_eq!(app.active_snapshot(), "content");

    // The clean outgoing paste is not the only draft a backup must account for.
    one_frame(app, &ctx, vec![command_key_event(egui::Key::K)]);
    assert!(app.command_palette_open);
    one_frame(app, &ctx, vec![egui::Event::Text("backup database".into())]);
    one_frame(
        app,
        &ctx,
        vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
    );
    assert!(!app.command_palette_open);
    assert!(app.repair_has_queued_input());
    assert!(!app.backup_pending);
    assert!(h.cmd_rx.is_empty());
    assert!(app.status.as_ref().is_some_and(|status| status.alert));

    one_frame(
        app,
        &ctx,
        vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(app.pending_editor_open.is_none());
    assert!(app.pending_selection_id.is_none());
    assert!(h.cmd_rx.is_empty());
}

#[test]
fn busy_target_retries_queued_edits_against_the_committed_body() {
    for (append, dirty) in [(false, true), (false, false), (true, true)] {
        let (mut h, _events) = make_app_with_event_tx();
        let app = &mut h.app;
        let ctx = egui::Context::default();
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("db");
        let db = Database::new(path.to_str().unwrap()).unwrap();
        db.pastes
            .create(app.selected_paste.as_ref().unwrap())
            .unwrap();
        let locks = app.locks.clone();
        let mut backend = crate::backend::spawn_backend_with_locks_and_owner(
            db.share().unwrap(),
            10 * 1024 * 1024,
            locks.clone(),
            app.lock_owner_id.clone(),
        );
        // Forward each command separately to hold the API reservation across
        // exactly the reply that attempts to transfer the editor lock.
        let forward = || {
            backend.cmd_tx.send(recv_cmd(&h.cmd_rx)).unwrap();
            backend.evt_rx.recv_timeout(Duration::from_secs(5)).unwrap()
        };
        assert!(app.acquire_paste_lock("alpha"));
        if dirty {
            set_active_content(app, "outgoing");
            app.mark_dirty();
        }
        let (target, reply) = if append {
            let other = Paste::new("old".into(), "Other".into());
            db.pastes.create(&other).unwrap();
            app.upsert_cached_paste_summary(&other);
            assert!(app.select_paste(other.id.clone()));
            app.paste_into_editor(&ctx, vec!["queued".into()]);
            (other.id, forward())
        } else {
            app.create_new_paste();
            one_frame(app, &ctx, vec![egui::Event::Text("queued".into())]);
            let created = forward();
            let CoreEvent::PasteCreated { paste, .. } = &created else {
                panic!("missing created paste");
            };
            let id = paste.id.clone();
            if dirty {
                app.apply_event(created);
                (id, forward())
            } else {
                (id, created)
            }
        };
        let mutation = locks.begin_mutation([target.as_str()], None).unwrap();
        app.focus_editor_next = true;
        one_frame(app, &ctx, vec![]);
        app.apply_event(reply);
        assert!(
            app.has_queued_editor_input(),
            "append={append}, dirty={dirty}"
        );
        assert_eq!(app.pending_selection_id.as_ref(), Some(&target));
        assert!(locks.is_locked("alpha").unwrap());
        one_frame(app, &ctx, vec![egui::Event::Text("?".into())]);
        one_frame(
            app,
            &ctx,
            vec![key_event(egui::Key::Backspace, egui::Modifiers::NONE)],
        );
        one_frame(app, &ctx, vec![egui::Event::Text("!".into())]);
        assert_eq!(
            app.active_snapshot(),
            if dirty { "outgoing" } else { "content" }
        );
        assert!(h.cmd_rx.is_empty());
        let update = serde_json::from_value(serde_json::json!({"content": "API"})).unwrap();
        db.pastes.update(&target, update, None).unwrap().unwrap();
        drop(mutation);

        // The retry and a replacement may arrive together while the old
        // editor still has focus. Only the target may receive the replacement.
        let mut retry = vec![command_key_event(egui::Key::S)];
        if append {
            // An earlier deferred Save can share a frame with fresh typing.
            app.deferred_discovery_events.append(&mut retry);
        }
        retry.extend([
            command_key_event(egui::Key::A),
            egui::Event::Text("replacement".into()),
        ]);
        one_frame(app, &ctx, retry);
        assert!(locks.is_locked(&target).unwrap());
        assert!(!locks.is_locked("alpha").unwrap());
        app.apply_event(forward());
        for _ in 0..5 {
            one_frame(app, &ctx, vec![]);
        }
        let expected = if append { "API\nqueued!" } else { "APIqueued!" };
        assert_eq!(app.active_snapshot(), expected);
        app.apply_event(forward());
        assert_eq!(app.save_status, SaveStatus::Saved);
        assert!(h.cmd_rx.is_empty());
        one_frame(app, &ctx, vec![]);
        assert_eq!(app.active_snapshot(), "replacement");
        assert_eq!(app.save_status, SaveStatus::Dirty);
        backend
            .shutdown_and_join(true, Duration::from_secs(5))
            .unwrap();
        drop(backend);
        drop(db);
        let reopened = Database::new(path.to_str().unwrap()).unwrap();
        assert_eq!(
            reopened.pastes.get(&target).unwrap().unwrap().content,
            expected
        );
        assert_eq!(
            reopened.pastes.get("alpha").unwrap().unwrap().content,
            if dirty { "outgoing" } else { "content" }
        );
    }
}

#[test]
fn a_save_error_cannot_split_typing_across_two_pastes() {
    for prefix in ["", "newno"] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        h.app.focus_editor_next = true;
        one_frame(&mut h.app, &ctx, vec![]);
        let original = h.app.active_snapshot();
        switch_waiting_for_save(&mut h, &ctx, prefix);
        fail_outgoing_save(&mut h.app);
        let suffix = &"newnote"[prefix.len()..];
        one_frame(
            &mut h.app,
            &ctx,
            vec![
                egui::Event::Text(suffix.into()),
                command_key_event(egui::Key::S),
            ],
        );
        assert_eq!(h.app.active_snapshot(), original);
        assert!(
            matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha")
        );
        fail_outgoing_save(&mut h.app);
        // Retrying alone does not move subsequent typing back to the old paste.
        one_frame(&mut h.app, &ctx, vec![egui::Event::Text("!".into())]);
        assert_eq!(h.app.active_snapshot(), original);
        one_frame(&mut h.app, &ctx, vec![command_key_event(egui::Key::A)]);
        finish_switch_after_retry(&mut h, &ctx);
        if !prefix.is_empty() {
            one_frame(&mut h.app, &ctx, vec![]);
            assert_eq!(h.app.active_snapshot(), prefix);
        }
        one_frame(&mut h.app, &ctx, vec![]);
        assert_eq!(h.app.active_snapshot(), "newnote");
        assert!(
            matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, content, .. } if id == "new" && content == "newnote")
        );
        one_frame(&mut h.app, &ctx, vec![]);
        assert_eq!(h.app.active_snapshot(), "newnote!");
    }
}

#[test]
fn a_refused_new_shortcut_keeps_typing_with_the_queued_editor() {
    for same_batch in [false, true] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        h.app.focus_editor_next = true;
        one_frame(&mut h.app, &ctx, vec![]);
        let original = h.app.active_snapshot();
        switch_waiting_for_save(&mut h, &ctx, "queued");
        fail_outgoing_save(&mut h.app);

        let suffix = egui::Event::Text(" suffix".into());
        let mut blocked_new = vec![command_key_event(egui::Key::N)];
        if same_batch {
            blocked_new.push(suffix.clone());
        }
        one_frame(&mut h.app, &ctx, blocked_new);
        let next_batch = if same_batch { vec![] } else { vec![suffix] };
        one_frame(&mut h.app, &ctx, next_batch);
        assert_eq!(h.app.active_snapshot(), original, "same_batch={same_batch}");
        assert!(h.cmd_rx.is_empty());

        finish_switch_after_retry(&mut h, &ctx);
        for _ in 0..3 {
            one_frame(&mut h.app, &ctx, vec![]);
        }
        assert_eq!(h.app.active_snapshot(), "queued suffix");
        assert!(matches!(
            recv_cmd(&h.cmd_rx),
            CoreCmd::UpdatePasteVirtual { id, content } if id == "new" && content == "queued suffix"
        ));
    }
}

#[test]
fn append_during_repair_preserves_earlier_edits_for_the_same_target() {
    let (mut h, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    switch_waiting_for_save(&mut h, &ctx, "first");
    let app = &mut h.app;
    fail_outgoing_save(app);
    one_frame(app, &ctx, vec![command_key_event(egui::Key::F)]);
    run_discovery_frame_with_modifiers(
        app,
        &ctx,
        vec![egui::Event::Paste("second".into())],
        primary_command_modifiers() | egui::Modifiers::SHIFT,
    );
    let opening = app.pending_editor_open.as_ref().unwrap();
    assert_eq!(opening.id(), Some("new"));
    assert_eq!(opening.phase, EditorOpenPhase::Repairing);
    assert_eq!(opening.input_batches.len(), 2);
    finish_switch_after_retry(&mut h, &ctx);
    let app = &mut h.app;
    one_frame(app, &ctx, vec![]);
    one_frame(app, &ctx, vec![]);
    assert_eq!(app.active_snapshot(), "first\nsecond");
}

#[test]
fn append_after_failed_creation_waits_for_its_unassigned_target() {
    for selected in [true, false] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut h.app;
        if !selected {
            app.clear_selection();
            app.all_pastes.clear();
            app.recompute_visible_pastes();
        }
        let before = app.active_snapshot();
        app.create_new_paste_with_content("original".into());
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&h.cmd_rx)
        else {
            panic!("missing create");
        };
        one_frame(app, &ctx, vec![egui::Event::Text(" suffix".into())]);
        app.apply_event(CoreEvent::PasteCreateFailed {
            request_id,
            content,
            message: "write failed".into(),
        });
        one_frame(app, &ctx, vec![command_key_event(egui::Key::F)]);
        assert!(ctx.memory(|memory| memory.has_focus(egui::Id::new(SEARCH_INPUT_ID))));
        run_discovery_frame_with_modifiers(
            app,
            &ctx,
            vec![egui::Event::Paste("second".into())],
            primary_command_modifiers() | egui::Modifiers::SHIFT,
        );
        assert!(app.repair_has_queued_input());
        assert_eq!(app.active_snapshot(), before);
        assert!(h.cmd_rx.is_empty());

        one_frame(app, &ctx, vec![command_key_event(egui::Key::S)]);
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&h.cmd_rx)
        else {
            panic!("missing retry");
        };
        assert!(content.is_empty());
        let paste = Paste::new(content, "Retried".into());
        let target = paste.id.clone();
        finish_creation(app, &h.cmd_rx, paste, Some(request_id));
        for _ in 0..3 {
            one_frame(app, &ctx, vec![]);
        }
        assert_eq!(app.active_snapshot(), "original suffix\nsecond");
        assert!(app.pending_editor_open.is_none());
        one_frame(app, &ctx, vec![command_key_event(egui::Key::S)]);
        assert!(
            matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual {id,content}
            if id == target && content == "original suffix\nsecond")
        );
    }
}

#[test]
fn choosing_the_queued_paste_in_the_picker_keeps_its_edits_during_repair() {
    let (mut h, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    switch_waiting_for_save(&mut h, &ctx, "first");
    let app = &mut h.app;
    fail_outgoing_save(app);
    one_frame(
        app,
        &ctx,
        vec![key_event(
            egui::Key::K,
            primary_command_modifiers() | egui::Modifiers::SHIFT,
        )],
    );
    assert!(app.paste_picker_open);
    app.open_palette_selection("new".into());
    assert!(!app.paste_picker_open);
    assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha"));
    // Reselection returns keyboard ownership to the target even before
    // the save is acknowledged, including if that retry fails again.
    one_frame(app, &ctx, vec![egui::Event::Text(" second".into())]);
    fail_outgoing_save(app);
    assert_eq!(app.pending_selection_id.as_deref(), Some("new"));
    finish_switch_after_retry(&mut h, &ctx);
    one_frame(&mut h.app, &ctx, vec![]);
    assert_eq!(h.app.active_snapshot(), "first");
    // A second selection can also arrive between replay frames.
    h.app.open_paste_picker();
    h.app.open_palette_selection("new".into());
    one_frame(&mut h.app, &ctx, vec![]);
    assert_eq!(h.app.active_snapshot(), "first second");
}

#[test]
fn escape_during_a_failed_switch_never_types_the_canceled_prefix_into_the_old_draft() {
    let (mut h, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    h.app.focus_editor_next = true;
    one_frame(&mut h.app, &ctx, vec![]);
    switch_waiting_for_save(&mut h, &ctx, "queued");
    fail_outgoing_save(&mut h.app);
    let before = h.app.active_snapshot();
    one_frame(
        &mut h.app,
        &ctx,
        vec![
            egui::Event::Text("suffix".into()),
            key_event(egui::Key::Escape, egui::Modifiers::NONE),
        ],
    );
    assert_eq!(h.app.active_snapshot(), before);
    assert!(h.app.pending_editor_open.is_none());
    assert!(h.app.pending_selection_id.is_none());
}

/// Start an autosave on the repaired draft and withhold the worker's reply.
fn autosaving_repair(h: &mut TestHarness, ctx: &egui::Context) -> Paste {
    switch_waiting_for_save(h, ctx, "queued");
    let app = &mut h.app;
    fail_outgoing_save(app);
    click_primary(
        virtual_editor_focus_support::editor_body_click_pos(),
        None,
        |events| one_frame(app, ctx, events),
    );
    one_frame(
        app,
        ctx,
        vec![
            command_key_event(egui::Key::A),
            egui::Event::Text("fixed".into()),
        ],
    );
    assert_eq!(app.active_snapshot(), "fixed");
    app.last_edit_at = Some(Instant::now() - app.autosave_delay);
    app.maybe_autosave();
    assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha"));
    let mut saved = app.selected_paste.clone().unwrap();
    saved.content = "fixed".into();
    saved
}

/// Deliver the requested paste and verify the two ordered input batches.
fn assert_replacement_after_retry(h: &mut TestHarness, ctx: &egui::Context) {
    let CoreCmd::GetPaste {
        id,
        selection_epoch,
    } = recv_cmd(&h.cmd_rx)
    else {
        panic!("missing load after retry");
    };
    assert_eq!(id, "new");
    let mut paste = Paste::new(String::new(), "New".into());
    paste.id = id;
    h.app.apply_event(CoreEvent::PasteLoaded {
        paste,
        selection_epoch,
    });
    one_frame(&mut h.app, ctx, vec![]);
    assert_eq!(h.app.active_snapshot(), "queued");
    one_frame(&mut h.app, ctx, vec![]);
    assert_eq!(h.app.active_snapshot(), "replacement");
}

#[test]
fn retry_during_autosave_transfers_later_typing_before_the_reply() {
    for failed in [false, true] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let mut saved = autosaving_repair(&mut h, &ctx);
        let app = &mut h.app;
        one_frame(app, &ctx, vec![egui::Event::Text("!".into())]);
        one_frame(app, &ctx, vec![command_key_event(egui::Key::S)]);
        assert!(h.cmd_rx.is_empty());
        one_frame(
            app,
            &ctx,
            vec![
                command_key_event(egui::Key::A),
                egui::Event::Text("replacement".into()),
            ],
        );
        assert_eq!(app.active_snapshot(), "fixed!");
        if failed {
            fail_outgoing_save(app);
        } else {
            app.apply_event(CoreEvent::PasteSaved {
                paste: saved.clone(),
            });
        }
        assert!(
            matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, content }
            if id == "alpha" && content == "fixed!")
        );
        saved.content = "fixed!".into();
        app.apply_event(CoreEvent::PasteSaved { paste: saved });
        assert_replacement_after_retry(&mut h, &ctx);
    }
}

#[test]
fn repairing_the_outgoing_draft_waits_for_explicit_save_or_escape_after_autosave() {
    for (cancel, from_palette) in [(false, false), (false, true), (true, false)] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let saved = autosaving_repair(&mut h, &ctx);
        let app = &mut h.app;
        app.apply_event(CoreEvent::PasteSaved { paste: saved });
        assert_eq!(app.selected_id.as_deref(), Some("alpha"));
        assert!(h.cmd_rx.is_empty());
        // After autosave the outgoing draft is clean, but abandoning the switch
        // would still lose all the input the user typed for the new paste.
        app.open_history_modal();
        app.open_diff_modal();
        assert!(!app.version_overlay_open());
        app.delete_selected();
        assert!(!app.send_delete_paste("new".into()));
        app.create_new_paste();
        assert!(!app.select_paste("other".into()));
        assert!(!app.select_paste("alpha".into()));
        assert!(h.cmd_rx.is_empty());
        assert_eq!(app.pending_selection_id.as_deref(), Some("new"));
        assert!(app.has_queued_editor_input());
        if cancel {
            one_frame(
                app,
                &ctx,
                vec![
                    egui::Event::Text("!".into()),
                    key_event(egui::Key::Escape, egui::Modifiers::NONE),
                ],
            );
            assert_eq!(app.active_snapshot(), "fixed!");
            assert!(app.pending_selection_id.is_none());
            assert!(app.pending_editor_open.is_none());
            assert!(h.cmd_rx.is_empty());
        } else {
            let mut retry = vec![
                command_key_event(egui::Key::S),
                command_key_event(egui::Key::A),
                egui::Event::Text("replacement".into()),
            ];
            if from_palette {
                one_frame(app, &ctx, vec![command_key_event(egui::Key::K)]);
                assert!(app.command_palette_open);
                retry.insert(0, key_event(egui::Key::Escape, egui::Modifiers::NONE));
            }
            one_frame(app, &ctx, retry);
            if from_palette {
                assert!(!app.command_palette_open);
                assert_eq!(app.active_snapshot(), "fixed");
                one_frame(app, &ctx, vec![]);
            }
            assert_replacement_after_retry(&mut h, &ctx);
        }
    }
}

#[test]
fn a_focus_change_deferred_before_an_error_waits_through_repair() {
    let (mut h, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    switch_waiting_for_save(&mut h, &ctx, "first");
    let app = &mut h.app;
    one_frame(app, &ctx, vec![command_key_event(egui::Key::N)]);
    fail_outgoing_save(app);
    one_frame(app, &ctx, vec![]);
    assert!(h.cmd_rx.is_empty(), "new must wait for the first editor");
    finish_switch_after_retry(&mut h, &ctx);
    let app = &mut h.app;
    one_frame(app, &ctx, vec![]);
    assert_eq!(app.active_snapshot(), "first");
    for _ in 0..3 {
        one_frame(app, &ctx, vec![]);
    }
    assert!(h
        .cmd_rx
        .try_iter()
        .any(|cmd| matches!(cmd, CoreCmd::CreatePaste { .. })));
}

#[test]
fn delete_undo_ack_keeps_the_opening_sidebar_or_picker_result() {
    for (outgoing_dirty, picker) in [(false, true), (true, true), (false, false), (true, false)] {
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut harness.app;
        app.notify(
            "Paste deleted.",
            Some(ToastAction::UndoDelete {
                undo_token: "undo-restored".into(),
            }),
        );
        app.restore_deleted_paste("undo-restored".into());
        assert!(matches!(
            recv_cmd(&harness.cmd_rx),
            CoreCmd::RestoreDeletedPaste { undo_token } if undo_token == "undo-restored"
        ));
        if outgoing_dirty {
            set_active_content(app, "outgoing draft");
            app.save_status = SaveStatus::Dirty;
        }
        app.all_pastes
            .push(test_summary("picked", "Picked", None, 0));
        app.recompute_visible_pastes();
        if picker {
            app.open_palette_selection("picked".into());
        } else {
            assert!(app.select_paste("picked".into()));
        }
        let first = recv_cmd(&harness.cmd_rx);
        let load = if outgoing_dirty {
            assert!(matches!(first, CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha"));
            None
        } else {
            Some(first)
        };
        if picker {
            one_frame(app, &ctx, vec![egui::Event::Text("for picked".into())]);
            assert!(app.pending_editor_open.as_ref().is_some_and(|opening| {
                opening.id() == Some("picked") && !opening.input_batches.is_empty()
            }));
        }

        let mut restored = Paste::new("restored content".into(), "Restored".into());
        restored.id = "restored".into();
        app.apply_event(CoreEvent::PasteRestored {
            paste: restored,
            undo_token: "undo-restored".into(),
        });
        assert_eq!(
            app.pending_editor_open
                .as_ref()
                .and_then(PendingEditorOpen::id),
            picker.then_some("picked"),
            "delete undo must leave the pending editor in charge of its input"
        );
        assert!(app.all_pastes.iter().any(|paste| paste.id == "restored"));
        assert!(matches!(
            recv_cmd(&harness.cmd_rx),
            CoreCmd::ListPastes { .. }
        ));
        let load = load.unwrap_or_else(|| {
            let mut outgoing = Paste::new("outgoing draft".into(), "Alpha".into());
            outgoing.id = "alpha".into();
            app.apply_event(CoreEvent::PasteSaved { paste: outgoing });
            recv_cmd(&harness.cmd_rx)
        });
        let CoreCmd::GetPaste {
            id,
            selection_epoch,
        } = load
        else {
            panic!("expected pending picker paste to load");
        };
        assert_eq!(id, "picked");
        let mut picked = Paste::new(String::new(), "Picked".into());
        picked.id = id;
        app.apply_event(CoreEvent::PasteLoaded {
            paste: picked,
            selection_epoch,
        });
        one_frame(app, &ctx, vec![]);
        assert_eq!(app.selected_id.as_deref(), Some("picked"));
        assert_eq!(
            app.active_snapshot(),
            if picker { "for picked" } else { "" }
        );
        assert!(app.pending_editor_open.is_none());
    }
}

#[test]
fn undo_flushes_unsaved_tags_before_opening_the_restored_paste() {
    let mut h = make_app();
    let app = &mut h.app;
    app.edit_tags = "one,two".into();
    app.refresh_metadata_dirty();
    let restored = Paste::new("restored body".into(), "Restored".into());
    let target = restored.id.clone();
    app.apply_event(CoreEvent::PasteRestored {
        paste: restored,
        undo_token: "undo".into(),
    });
    assert!(
        matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteMeta { tags: Some(tags), .. } if tags == ["one", "two"])
    );
    assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::ListPastes { .. }));
    let mut saved = app.selected_paste.clone().unwrap();
    saved.tags = vec!["one".into(), "two".into()];
    app.apply_event(CoreEvent::PasteMetaSaved { paste: saved });
    assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::GetPaste { id, .. } if id == target));
}

#[test]
fn delayed_picker_open_replays_two_native_cuts_separately() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut harness.app;
    app.open_palette_selection("picked".into());
    for _ in 0..2 {
        one_frame(
            app,
            &ctx,
            vec![
                key_event(egui::Key::ArrowRight, egui::Modifiers::SHIFT),
                command_key_event(egui::Key::X),
                egui::Event::Cut,
            ],
        );
    }
    let mut loaded = Paste::new("abc".into(), "Picked".into());
    loaded.id = "picked".into();
    app.apply_event(CoreEvent::PasteLoaded {
        paste: loaded,
        selection_epoch: app.active_buffer_epoch,
    });
    for (clipboard, body) in [("a", "bc"), ("b", "c")] {
        let output = one_frame(app, &ctx, vec![]);
        let copied: Vec<_> = output
            .platform_output
            .commands
            .iter()
            .filter_map(|command| {
                if let egui::OutputCommand::CopyText(text) = command {
                    Some(text.as_str())
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(copied, vec![clipboard]);
        assert_eq!(app.active_snapshot(), body);
    }
}

#[test]
fn delayed_editor_save_dispatches_before_a_later_native_undo() {
    for (second_save, disconnect, undo) in [
        (false, false, "next"),
        (true, false, "next"),
        (true, true, "next"),
        (true, false, "late"),
        (true, false, "same"),
    ] {
        let (mut harness, events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut harness.app;
        one_frame(
            app,
            &ctx,
            vec![
                command_key_event(egui::Key::N),
                egui::Event::Text("first".into()),
                command_key_event(egui::Key::S),
            ],
        );
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&harness.cmd_rx)
        else {
            panic!("expected a new paste request");
        };
        // The first batch's suffix is still deferred when the next batch arrives.
        if second_save {
            let mut batch = vec![
                command_key_event(egui::Key::A),
                egui::Event::Text("second".into()),
                command_key_event(egui::Key::S),
            ];
            if undo == "same" {
                batch.push(command_key_event(egui::Key::Z));
            }
            one_frame(app, &ctx, batch);
        }
        if undo == "next" {
            one_frame(app, &ctx, vec![command_key_event(egui::Key::Z)]);
        }
        let loaded = Paste::new(content, "New".into());
        let target = loaded.id.clone();
        app.apply_event(CoreEvent::PasteCreated {
            request_id: Some(request_id),
            paste: loaded.clone(),
        });
        app.apply_event(CoreEvent::PasteLoaded {
            paste: loaded,
            selection_epoch: app.active_buffer_epoch,
        });
        one_frame(app, &ctx, vec![]);
        assert!(harness.cmd_rx.try_iter().any(|command| matches!(
            command,
            CoreCmd::UpdatePasteVirtual { id, content, .. }
                if id == target && content == "first"
        )));
        if second_save {
            // Hold the first reply beyond the frame that would replay Undo.
            one_frame(app, &ctx, vec![]);
            if undo == "late" {
                one_frame(app, &ctx, vec![command_key_event(egui::Key::Z)]);
            } else {
                one_frame(app, &ctx, vec![]);
                assert_eq!(app.active_snapshot(), "second");
            }
            assert!(harness.cmd_rx.is_empty());
            if disconnect {
                drop(events);
                one_frame(app, &ctx, vec![]);
                assert_eq!(app.active_snapshot(), "first");
                assert!(!app.has_queued_editor_input());
                continue;
            }
            let mut saved = app.selected_paste.clone().unwrap();
            saved.content = "first".into();
            app.apply_event(CoreEvent::PasteSaved { paste: saved });
            assert!(
                matches!(recv_cmd(&harness.cmd_rx), CoreCmd::UpdatePasteVirtual { id, content }
            if id == target && content == "second")
            );
        }
        app.apply_event(CoreEvent::Error {
            source: crate::backend::CoreErrorSource::SaveContent,
            message: "Save failed".into(),
        });
        assert_eq!(
            app.status.as_ref().map(|status| status.text.as_str()),
            Some("Save failed")
        );
        one_frame(app, &ctx, vec![]);
        assert_eq!(
            app.active_snapshot(),
            if second_save { "first" } else { "" }
        );
    }
}
