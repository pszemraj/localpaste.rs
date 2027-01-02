//! Which control receives input while a failed editor switch waits for retry.

use super::*;
use crate::app::ui::editor_toolbar::MORE_MENU_LABEL;

#[test]
fn worker_disconnect_keeps_insertions_available_to_copy_without_replaying_them() {
    for (created, dirty, body) in [
        (false, false, ""),
        (false, false, "clipboard"),
        (true, false, "clipboard"),
        (true, true, ""),
    ] {
        check_disconnected_creation(created, dirty, body);
    }
}

/// A buffered success can initiate a load or an outgoing save before the UI
/// observes the event channel disconnect.
fn check_disconnected_creation(created: bool, dirty: bool, body: &str) {
    let (mut h, events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    if dirty {
        h.app.mark_dirty();
    }
    h.app.create_new_paste_with_content(body.into());
    let CoreCmd::CreatePaste { request_id, .. } = recv_cmd(&h.cmd_rx) else {
        panic!("missing create");
    };
    one_frame(
        &mut h.app,
        &ctx,
        vec![
            egui::Event::Text("typed".into()),
            key_event(egui::Key::Enter, egui::Modifiers::NONE),
            egui::Event::Paste("pasted".into()),
            key_event(egui::Key::Backspace, egui::Modifiers::NONE),
            egui::Event::Ime(egui::ImeEvent::Commit("日本".into())),
        ],
    );
    if created {
        events
            .send(CoreEvent::PasteCreated {
                paste: Paste::new(body.into(), "New".into()),
                request_id: Some(request_id),
            })
            .unwrap();
    }
    drop(h.cmd_rx);
    drop(events);
    let mut close = egui::RawInput {
        screen_rect: Some(virtual_editor_focus_support::screen_rect()),
        ..Default::default()
    };
    close
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let output = run_full_update_with_input(&mut h.app, &ctx, close.clone());
    assert!(output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));
    assert!(h.app.pending_editor_open.is_none());
    let prefix = if created { "" } else { body };
    let recovered = format!("{prefix}typed\npasted日本");
    assert_eq!(h.app.backend_recovery_text, recovered);
    let expected = if created && !dirty { "" } else { "content" };
    assert_eq!(h.app.active_snapshot(), expected);
    let output = run_full_update_with_input(&mut h.app, &ctx, close.clone());
    assert!(output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));

    let pos = rendered_label_center(&output, "Copy queued text");
    one_frame(&mut h.app, &ctx, primary_pointer_events(pos, true));
    let output = one_frame(&mut h.app, &ctx, primary_pointer_events(pos, false));
    assert!(output.platform_output.commands.iter().any(
        |command| matches!(command, egui::OutputCommand::CopyText(text) if text == &recovered)
    ));
    assert!(h.app.backend_recovery_copied);
    assert_eq!(h.app.active_snapshot(), expected);
    if dirty {
        assert_eq!(h.app.save_status, SaveStatus::Dirty);
        return;
    }
    let output = run_full_update_with_input(&mut h.app, &ctx, close);
    assert!(!output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));
}

#[test]
fn search_during_clipboard_creation_keeps_the_payload_and_query_separate() {
    for success in [false, true] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut h.app;
        one_frame(app, &ctx, vec![]);
        let search = ctx
            .read_response(egui::Id::new(SEARCH_INPUT_ID))
            .unwrap()
            .rect
            .center();
        app.create_new_paste_with_content("clipboard".into());
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&h.cmd_rx)
        else {
            panic!("missing create");
        };
        let mut click = primary_pointer_events(search, true);
        click.extend(primary_pointer_events(search, false));
        click.push(egui::Event::Text("query".into()));
        one_frame(app, &ctx, click);
        assert!(app.has_queued_editor_input());
        if success {
            finish_creation(
                app,
                &h.cmd_rx,
                Paste::new(content, "New".into()),
                Some(request_id),
            );
        } else {
            app.apply_event(CoreEvent::PasteCreateFailed {
                request_id,
                content,
                message: "Too large".into(),
            });
            assert!(app.repair_has_queued_input());
        }
        run_frames(5, || one_frame(app, &ctx, vec![]));
        assert_eq!(app.search_query, "query", "creation succeeded = {success}");
        if success {
            assert_eq!(app.active_snapshot(), "clipboard");
        } else {
            assert_eq!(app.active_snapshot(), "content");
            app.handle_backend_event_channel_disconnected();
            assert_eq!(app.backend_recovery_text, "clipboard");
        }
    }
}

#[test]
fn escape_after_palette_find_dismisses_only_find() {
    let (mut h, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    h.app.focus_editor_next = true;
    one_frame(&mut h.app, &ctx, vec![]);
    switch_waiting_for_save(&mut h, &ctx, "queued");
    fail_outgoing_save(&mut h.app);
    // Opening and dismissing the palette in one batch must not discard the draft.
    one_frame(
        &mut h.app,
        &ctx,
        vec![
            command_key_event(egui::Key::K),
            key_event(egui::Key::Escape, egui::Modifiers::NONE),
        ],
    );
    one_frame(&mut h.app, &ctx, vec![]);
    assert!(!h.app.command_palette_open);
    assert!(h.app.repair_has_queued_input());

    one_frame(
        &mut h.app,
        &ctx,
        vec![
            command_key_event(egui::Key::K),
            command_key_event(egui::Key::S),
            egui::Event::Text("Find in paste".into()),
        ],
    );
    assert!(h.app.command_palette_open);
    one_frame(&mut h.app, &ctx, vec![]);
    assert_eq!(h.app.command_palette_query, "Find in paste");
    assert!(h.cmd_rx.is_empty());
    one_frame(
        &mut h.app,
        &ctx,
        vec![
            key_event(egui::Key::Enter, egui::Modifiers::NONE),
            key_event(egui::Key::Escape, egui::Modifiers::NONE),
        ],
    );
    assert!(h.app.editor_find.open);
    one_frame(&mut h.app, &ctx, vec![]);
    assert!(!h.app.editor_find.open);
    assert!(h.app.repair_has_queued_input());
}

#[test]
fn only_toolbar_actions_that_take_focus_redirect_queued_typing() {
    for (label, same_batch) in [
        ("History", false),
        ("Diff", true),
        ("Find", false),
        ("Find", true),
        ("Next", false),
        ("Prev", true),
        ("Case", false),
        (MORE_MENU_LABEL, true),
    ] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let targets_find = !matches!(label, "History" | "Diff" | MORE_MENU_LABEL);
        h.app.editor_find.open = targets_find && label != "Find";
        h.app.focus_editor_next = true;
        one_frame(&mut h.app, &ctx, vec![]);
        let original = h.app.active_snapshot();
        switch_waiting_for_save(&mut h, &ctx, "queued");
        fail_outgoing_save(&mut h.app);

        let rendered = one_frame(&mut h.app, &ctx, vec![]);
        let pos = rendered_label_center(&rendered, label);
        one_frame(&mut h.app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        let mut click = primary_pointer_events(pos, true);
        click.extend(primary_pointer_events(pos, false));
        let suffix = egui::Event::Text(" suffix".into());
        if same_batch {
            click.push(suffix.clone());
        }
        one_frame(&mut h.app, &ctx, click);
        assert!(!h.app.version_overlay_open());
        if targets_find {
            assert!(ctx.memory(|m| m.has_focus(egui::Id::new(EDITOR_FIND_INPUT_ID))));
        } else if label == MORE_MENU_LABEL {
            assert!(egui::Popup::is_any_open(&ctx));
        } else {
            assert_eq!(
                h.app.status.as_ref().map(|status| status.text.as_str()),
                Some("Save to resume queued input or press Escape to discard it."),
                "{label} must reach its refusal"
            );
        }
        one_frame(
            &mut h.app,
            &ctx,
            if same_batch { vec![] } else { vec![suffix] },
        );
        assert_eq!(h.app.active_snapshot(), original, "{label}");
        if label == MORE_MENU_LABEL {
            one_frame(
                &mut h.app,
                &ctx,
                vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
            );
            assert_eq!(h.app.active_snapshot(), original, "Enter in More");
            one_frame(
                &mut h.app,
                &ctx,
                vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
            );
        }
        let return_to_draft = targets_find && same_batch;
        let expected = if targets_find {
            assert_eq!(h.app.editor_find.query, " suffix", "{label}");
            "queued"
        } else if label == MORE_MENU_LABEL {
            "queued suffix\n"
        } else {
            "queued suffix"
        };
        if return_to_draft {
            one_frame(
                &mut h.app,
                &ctx,
                vec![
                    egui::Event::Text(" xyz".into()),
                    key_event(egui::Key::Escape, egui::Modifiers::NONE),
                ],
            );
            one_frame(&mut h.app, &ctx, vec![]);
            assert_eq!(h.app.active_snapshot(), original, "{label}");
            assert_eq!(h.app.editor_find.query, " suffix xyz", "{label}");
            assert!(!h.app.editor_find.open);
            assert!(h.app.repair_has_queued_input(), "Escape closes Find first");
        }

        finish_switch_after_retry(&mut h, &ctx);
        for _ in 0..4 {
            one_frame(&mut h.app, &ctx, vec![]);
        }
        assert_eq!(h.app.active_snapshot(), expected, "{label}");
        if return_to_draft {
            assert_eq!(h.app.save_status, SaveStatus::Dirty);
            assert!(h.cmd_rx.is_empty());
        } else {
            assert!(matches!(
                recv_cmd(&h.cmd_rx),
                CoreCmd::UpdatePasteVirtual { id, content } if id == "new" && content == expected
            ));
        }
    }
}

#[test]
fn popup_typeahead_and_dismissal_leave_queued_edits_intact() {
    for (label, dismiss, retry_first) in [
        ("Auto", egui::Key::Escape, true),
        ("Auto", egui::Key::Escape, false),
        ("All fields", egui::Key::Enter, false),
    ] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        h.app.focus_editor_next = true;
        one_frame(&mut h.app, &ctx, vec![]);
        switch_waiting_for_save(&mut h, &ctx, "queued");
        fail_outgoing_save(&mut h.app);
        let rendered = one_frame(&mut h.app, &ctx, vec![]);
        let pos = rendered_label_center(&rendered, label);
        click_primary(pos, None, |events| one_frame(&mut h.app, &ctx, events));
        assert!(egui::Popup::is_any_open(&ctx), "{label}");
        if retry_first {
            one_frame(&mut h.app, &ctx, vec![command_key_event(egui::Key::S)]);
            assert!(egui::Popup::is_any_open(&ctx));
            one_frame(
                &mut h.app,
                &ctx,
                vec![key_event(dismiss, egui::Modifiers::NONE)],
            );
            assert!(!egui::Popup::is_any_open(&ctx));
            assert!(h.app.has_queued_editor_input());
            continue;
        }
        if label == "Auto" {
            one_frame(&mut h.app, &ctx, vec![egui::Event::Text("py".into())]);
            assert_eq!(h.app.edit_language.as_deref(), Some("python"));
        }
        one_frame(
            &mut h.app,
            &ctx,
            vec![
                key_event(dismiss, egui::Modifiers::NONE),
                egui::Event::Text(" suffix".into()),
            ],
        );
        assert!(!egui::Popup::is_any_open(&ctx));
        assert!(!h.app.metadata_dirty);
        assert!(h.app.repair_has_queued_input());
        one_frame(&mut h.app, &ctx, vec![]);
        finish_switch_after_retry(&mut h, &ctx);
        for _ in 0..3 {
            one_frame(&mut h.app, &ctx, vec![]);
        }
        assert_eq!(h.app.active_snapshot(), "queued suffix", "{label}");
    }
}

#[test]
fn clicking_a_text_field_lets_it_take_typing_during_a_failed_switch() {
    for input in [SEARCH_INPUT_ID, TITLE_INPUT_ID, VIRTUAL_EDITOR_ID] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        h.app.editor_find.open = input == VIRTUAL_EDITOR_ID;
        h.app.focus_editor_next = true;
        one_frame(&mut h.app, &ctx, vec![]);
        let original = h.app.active_snapshot();
        switch_waiting_for_save(&mut h, &ctx, "queued");
        fail_outgoing_save(&mut h.app);
        let rendered = one_frame(&mut h.app, &ctx, vec![]);
        let id = egui::Id::new(input);
        let pos = if input == VIRTUAL_EDITOR_ID {
            rendered_label_center(&rendered, "Close")
        } else {
            ctx.read_response(id).unwrap().interact_rect.center()
        };
        click_primary(pos, None, |events| one_frame(&mut h.app, &ctx, events));
        assert!(ctx.memory(|memory| memory.has_focus(id)));
        if input == VIRTUAL_EDITOR_ID {
            let rendered = one_frame(&mut h.app, &ctx, vec![]);
            let find = rendered_label_center(&rendered, "Find");
            let mut events = vec![egui::Event::Text("repair".into())];
            events.extend(primary_pointer_events(find, true));
            events.extend(primary_pointer_events(find, false));
            one_frame(&mut h.app, &ctx, events);
            one_frame(&mut h.app, &ctx, vec![]);
            assert!(h.app.editor_find.open);
            assert!(h.app.active_snapshot().contains("repair"));
            assert!(h.app.repair_has_queued_input());
            continue;
        }
        one_frame(&mut h.app, &ctx, vec![command_key_event(egui::Key::A)]);
        one_frame(&mut h.app, &ctx, vec![egui::Event::Text("repair".into())]);
        let value = if input == SEARCH_INPUT_ID {
            &h.app.search_query
        } else {
            &h.app.edit_name
        };
        assert_eq!(value, "repair", "{input}");
        assert_eq!(h.app.active_snapshot(), original);
        if input == TITLE_INPUT_ID {
            one_frame(
                &mut h.app,
                &ctx,
                vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
            );
            assert_ne!(h.app.edit_name, "repair");
            let mut press = primary_pointer_events(pos, true);
            press.push(key_event(egui::Key::Escape, egui::Modifiers::NONE));
            one_frame(&mut h.app, &ctx, press);
            one_frame(&mut h.app, &ctx, primary_pointer_events(pos, false));
        }
        assert!(h.app.repair_has_queued_input());
    }
}
