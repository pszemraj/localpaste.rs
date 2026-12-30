//! `Ctrl/Cmd+Shift+V` inserts clipboard text into the open paste from any focus.

use super::*;

fn command_shift() -> egui::Modifiers {
    egui::Modifiers {
        shift: true,
        ..primary_command_modifiers()
    }
}

/// Sends egui-winit's native shape: Paste only, with the chord in frame modifiers.
fn press_paste_into_editor(harness: &mut TestHarness, ctx: &egui::Context, text: &str) {
    run_discovery_frame_with_modifiers(
        &mut harness.app,
        ctx,
        vec![egui::Event::Paste(text.into())],
        command_shift(),
    );
    run_discovery_frame_once(&mut harness.app, ctx, Vec::new());
}

fn drain_cmds(harness: &TestHarness) -> Vec<CoreCmd> {
    harness.cmd_rx.try_iter().collect()
}

/// Build a body reply for a named row at the current selection epoch.
fn load_reply(app: &LocalPasteApp, id: &str, name: &str, content: &str) -> CoreEvent {
    let mut paste = Paste::new(content.into(), name.into());
    paste.id = id.into();
    CoreEvent::PasteLoaded {
        paste,
        selection_epoch: app.active_buffer_epoch,
    }
}

fn beta_loaded(app: &LocalPasteApp) -> CoreEvent {
    load_reply(app, "beta", "Beta", "beta body")
}

fn load_alpha(app: &mut LocalPasteApp, content: &str) {
    app.apply_event(load_reply(app, "alpha", "Alpha", content));
}

#[test]
fn command_shift_v_uses_caret_only_in_focused_editor_and_appends_elsewhere() {
    for focus in ["editor", "deactivated", "search"] {
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        harness.app.reset_virtual_editor("hello world");
        harness.app.focus_editor_next = true;
        run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
        harness
            .app
            .virtual_editor_state
            .restore_selection(5, None, "hello world".chars().count());
        match focus {
            "deactivated" => {
                run_discovery_frame_once(
                    &mut harness.app,
                    &ctx,
                    vec![egui::Event::WindowFocused(false)],
                );
                run_discovery_frame_once(
                    &mut harness.app,
                    &ctx,
                    vec![egui::Event::WindowFocused(true)],
                );
                assert!(!harness.app.virtual_editor_state.has_focus);
            }
            "search" => {
                harness.app.search_focus_requested = true;
                run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
                run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
                assert!(ctx.egui_wants_keyboard_input());
                assert!(!harness.app.virtual_editor_state.has_focus);
            }
            _ => assert!(harness.app.virtual_editor_state.has_focus),
        }
        drain_cmds(&harness);

        press_paste_into_editor(&mut harness, &ctx, ",");

        let expected = match focus {
            "editor" => "hello, world",
            _ => "hello world\n,",
        };
        assert_eq!(harness.app.active_snapshot(), expected, "{focus}");
        assert_eq!(
            harness.app.virtual_editor_state.cursor(),
            expected.find(',').unwrap() + 1,
            "{focus}"
        );
        assert_eq!(harness.app.search_query, "", "{focus}");
        assert!(harness.app.virtual_editor_state.has_focus, "{focus}");
        assert!(
            !drain_cmds(&harness)
                .iter()
                .any(|cmd| matches!(cmd, CoreCmd::CreatePaste { .. })),
            "{focus}"
        );
    }
}

#[test]
fn command_shift_v_without_open_paste_appends_to_top_paste_after_load() {
    for existing in ["line one", "line one\n", ""] {
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        harness.app.selected_id = None;
        harness.app.selected_paste = None;
        harness.app.reset_virtual_editor("");

        press_paste_into_editor(&mut harness, &ctx, "clip");

        let cmds = drain_cmds(&harness);
        assert!(cmds
            .iter()
            .any(|cmd| matches!(cmd, CoreCmd::GetPaste { id, .. } if id == "alpha")));
        assert!(!cmds
            .iter()
            .any(|cmd| matches!(cmd, CoreCmd::CreatePaste { .. })));
        load_alpha(&mut harness.app, existing);
        run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());

        let expected = match existing {
            "" => "clip".to_string(),
            "line one" => "line one\nclip".to_string(),
            _ => format!("{existing}clip"),
        };
        assert_eq!(harness.app.active_snapshot(), expected);
        assert!(harness.app.pending_editor_open.is_none());
        assert!(harness.app.virtual_editor_state.has_focus);
        assert_eq!(harness.app.save_status, SaveStatus::Dirty);
    }
}

#[test]
fn command_shift_v_appends_after_an_abandoned_ime_composition() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    harness.app.reset_virtual_editor("hello world");
    harness.app.focus_editor_next = true;
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
    harness.app.virtual_editor_state.set_cursor(5, 11);
    run_discovery_frame_once(
        &mut harness.app,
        &ctx,
        vec![egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "に".into(),
            active_range_chars: None,
        })],
    );
    assert!(harness.app.virtual_editor_state.ime.preedit_range.is_some());
    harness.app.search_focus_requested = true;
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
    assert!(!harness.app.virtual_editor_state.has_focus);

    press_paste_into_editor(&mut harness, &ctx, "clip");

    let expected = "hello world\nclip";
    assert_eq!(harness.app.active_snapshot(), expected);
    assert_eq!(
        harness.app.virtual_editor_state.cursor(),
        expected.chars().count()
    );
    assert!(harness.app.virtual_editor_state.ime.preedit_range.is_none());
}

#[test]
fn command_shift_v_on_load_keeps_the_caret_after_the_text_with_find_open() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    harness.app.selected_id = None;
    harness.app.selected_paste = None;
    harness.app.reset_virtual_editor("");
    harness.app.open_editor_find();
    harness.app.set_editor_find_query("needle".into());
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());

    press_paste_into_editor(&mut harness, &ctx, "clip");
    load_alpha(&mut harness.app, "needle one\nneedle two");
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());

    let expected = "needle one\nneedle two\nclip";
    assert_eq!(harness.app.active_snapshot(), expected);
    assert_eq!(
        harness.app.virtual_editor_state.cursor(),
        expected.chars().count()
    );
    assert!(harness.app.virtual_editor_state.selection_range().is_none());
    assert_eq!(harness.app.editor_find.matches.len(), 2);
}

#[test]
fn command_shift_v_repeated_presses_append_each_payload_in_order() {
    // Loaded or still loading, with presses in separate frames or in one native batch.
    for (loaded_first, same_batch) in [(false, false), (false, true), (true, false), (true, true)] {
        let case = format!("loaded_first={loaded_first} same_batch={same_batch}");
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        harness.app.selected_id = None;
        harness.app.selected_paste = None;
        harness.app.reset_virtual_editor("");
        if loaded_first {
            assert!(harness.app.select_paste("alpha".into()));
            load_alpha(&mut harness.app, "existing");
            run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
        }

        if same_batch {
            run_discovery_frame_with_modifiers(
                &mut harness.app,
                &ctx,
                vec![
                    egui::Event::Paste("first".into()),
                    egui::Event::Paste("second".into()),
                ],
                command_shift(),
            );
            run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
        } else {
            press_paste_into_editor(&mut harness, &ctx, "first");
            press_paste_into_editor(&mut harness, &ctx, "second");
        }
        if !loaded_first {
            load_alpha(&mut harness.app, "existing");
            run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
            run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
        }

        // Every case matches the paste loading before the first press.
        assert_eq!(
            harness.app.active_snapshot(),
            "existing\nfirstsecond",
            "{case}"
        );
        assert!(harness.app.pending_editor_open.is_none(), "{case}");
        for expected in ["existing\nfirst", "existing"] {
            harness
                .app
                .apply_virtual_commands(&ctx, &[VirtualInputCommand::Undo]);
            assert_eq!(harness.app.active_snapshot(), expected, "{case}");
        }
    }
}

#[test]
fn command_shift_v_after_switching_pastes_appends_whether_or_not_loaded() {
    for loaded_first in [false, true] {
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        harness
            .app
            .pastes
            .push(test_summary("beta", "Beta", None, 9));
        run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
        assert!(harness.app.select_paste("beta".into()));
        if loaded_first {
            harness.app.apply_event(beta_loaded(&harness.app));
            run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
            assert!(!harness.app.virtual_editor_state.has_focus);
        }

        press_paste_into_editor(&mut harness, &ctx, "clip");
        if !loaded_first {
            harness.app.apply_event(beta_loaded(&harness.app));
            run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
        }

        assert_eq!(
            harness.app.active_snapshot(),
            "beta body\nclip",
            "loaded_first={loaded_first}"
        );
        assert!(harness.app.virtual_editor_state.has_focus);
    }
}

#[test]
fn command_shift_v_after_sidebar_release_in_the_same_batch_targets_the_clicked_paste() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut harness.app;
    app.reset_virtual_editor("alpha body");
    app.all_pastes.push(test_summary("beta", "Beta", None, 9));
    app.pastes = app.all_pastes.clone().into();
    let output = run_discovery_frame_once(app, &ctx, vec![]);
    let beta = rendered_label_center(&output, "Beta");
    run_discovery_frame_once(app, &ctx, primary_pointer_events(beta, true));

    let mut release_and_paste = primary_pointer_events(beta, false);
    release_and_paste.extend([
        egui::Event::ModifiersChanged(command_shift()),
        egui::Event::Paste("clip".into()),
        egui::Event::ModifiersChanged(egui::Modifiers::NONE),
    ]);
    run_discovery_frame_once(app, &ctx, release_and_paste);
    run_discovery_frame_once(app, &ctx, vec![]);

    assert_eq!(app.selected_id.as_deref(), Some("beta"));
    assert!(!harness.cmd_rx.try_iter().any(|command| matches!(
        command,
        CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha"
    )));
    app.apply_event(beta_loaded(app));
    run_discovery_frame_once(app, &ctx, vec![]);
    assert_eq!(app.active_snapshot(), "beta body\nclip");
}

#[test]
fn plain_paste_before_a_same_batch_sidebar_click_stays_in_the_focused_editor() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut harness.app;
    app.reset_virtual_editor("alpha body");
    app.focus_editor_next = true;
    app.all_pastes.push(test_summary("beta", "Beta", None, 9));
    app.pastes = app.all_pastes.clone().into();
    let output = run_discovery_frame_once(app, &ctx, vec![]);
    let beta = rendered_label_center(&output, "Beta");
    assert!(app.virtual_editor_state.has_focus);

    let mut paste_and_click = vec![egui::Event::Paste("clip ".into())];
    paste_and_click.extend(primary_pointer_events(beta, true));
    paste_and_click.extend(primary_pointer_events(beta, false));
    run_discovery_frame_with_modifiers(app, &ctx, paste_and_click, primary_command_modifiers());
    run_discovery_frame_once(app, &ctx, vec![]);

    assert_eq!(app.pending_selection_id.as_deref(), Some("beta"));
    assert!(harness.cmd_rx.try_iter().any(|command| matches!(
        command,
        CoreCmd::UpdatePasteVirtual { id, content, .. }
            if id == "alpha" && content == "clip alpha body"
    )));
}

/// The arrow runs now and the clipboard payload runs in the next input slice.
fn select_and_append(app: &mut LocalPasteApp, ctx: &egui::Context) {
    app.reset_virtual_editor("alpha body");
    app.all_pastes.push(test_summary("beta", "Beta", None, 9));
    app.pastes = app.all_pastes.clone().into();
    run_discovery_frame_once(app, ctx, vec![]);
    assert!(!app.virtual_editor_state.has_focus);
    run_discovery_frame_once(
        app,
        ctx,
        vec![
            key_event(egui::Key::ArrowDown, egui::Modifiers::NONE),
            egui::Event::ModifiersChanged(command_shift()),
            egui::Event::Paste("clip".into()),
        ],
    );
}

#[test]
fn command_shift_v_after_a_same_batch_sidebar_arrow_follows_the_new_selection() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut harness.app;
    select_and_append(app, &ctx);
    run_discovery_frame_once(app, &ctx, vec![]);
    assert_eq!(app.selected_id.as_deref(), Some("beta"));
    app.apply_event(beta_loaded(app));
    run_discovery_frame_once(app, &ctx, vec![]);

    assert_eq!(app.active_snapshot(), "beta body\nclip");
}

#[test]
fn deferred_shift_paste_keeps_the_sidebar_target_when_its_save_reply_arrives() {
    for save_failed in [true, false] {
        let (mut h, replies) = make_app_with_event_tx();
        let app = &mut h.app;
        let ctx = egui::Context::default();
        app.mark_dirty();
        select_and_append(app, &ctx);
        assert!(
            matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha")
        );
        // The next frame drains this reply before rendering the deferred paste.
        let locks = app.locks.clone();
        let busy = (!save_failed).then(|| locks.begin_mutation(["beta"], None).unwrap());
        let mut paste = app.selected_paste.clone().unwrap();
        paste.content = app.active_snapshot();
        let reply = if save_failed {
            CoreEvent::Error {
                source: crate::backend::CoreErrorSource::SaveContent,
                message: "save failed".into(),
            }
        } else {
            CoreEvent::PasteSaved {
                paste: paste.clone(),
            }
        };
        replies.send(reply).unwrap();
        run_discovery_frame_once(app, &ctx, vec![]);
        drop(busy);
        assert_eq!(app.active_snapshot(), "alpha body");
        assert_eq!(app.pending_selection_id.as_deref(), Some("beta"));
        assert!(app.repair_has_queued_input());

        let retry = vec![
            egui::Event::Text("!".into()),
            command_key_event(egui::Key::S),
        ];
        run_discovery_frame_once(app, &ctx, retry);
        if save_failed {
            assert!(
                matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, content } if id == "alpha" && content == "alpha body")
            );
            app.apply_event(CoreEvent::PasteSaved { paste });
        }
        assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::GetPaste { id, .. } if id == "beta"));
        app.apply_event(beta_loaded(app));
        run_frames(2, || run_discovery_frame_once(app, &ctx, vec![]));
        assert_eq!(app.active_snapshot(), "beta body\nclip!");
        assert!(
            matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual { id, content } if id == "beta" && content == "beta body\nclip!")
        );
    }
}

#[test]
fn command_shift_v_after_same_batch_typing_flushes_the_focused_query_first() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut harness.app;
    app.reset_virtual_editor("alpha body");
    app.search_focus_requested = true;
    run_discovery_frame_once(app, &ctx, vec![]);
    run_discovery_frame_once(app, &ctx, vec![]);
    assert!(ctx.egui_wants_keyboard_input());
    assert!(!app.virtual_editor_state.has_focus);

    run_discovery_frame_once(
        app,
        &ctx,
        vec![
            egui::Event::Text("query".into()),
            egui::Event::ModifiersChanged(command_shift()),
            egui::Event::Paste("clip".into()),
        ],
    );
    run_discovery_frame_once(app, &ctx, vec![]);

    assert_eq!(app.search_query, "query");
    assert_eq!(app.active_snapshot(), "alpha body\nclip");
}

#[test]
fn command_shift_v_replays_typing_and_save_after_loading_the_append_target() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut harness.app;
    app.selected_id = None;
    app.selected_paste = None;
    app.reset_virtual_editor("");
    run_discovery_frame_once(app, &ctx, vec![]);
    run_discovery_frame_once(
        app,
        &ctx,
        vec![
            egui::Event::ModifiersChanged(command_shift()),
            egui::Event::Paste("clip".into()),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            egui::Event::Text("!".into()),
            command_key_event(egui::Key::S),
        ],
    );
    run_discovery_frame_once(app, &ctx, vec![]);
    assert!(harness
        .cmd_rx
        .try_iter()
        .any(|command| matches!(command, CoreCmd::GetPaste { id, .. } if id == "alpha")));
    load_alpha(app, "alpha body");
    run_discovery_frame_once(app, &ctx, vec![]);
    run_discovery_frame_once(app, &ctx, vec![]);

    assert_eq!(app.active_snapshot(), "alpha body\nclip!");
    assert!(harness
        .cmd_rx
        .try_iter()
        .any(|command| matches!(command, CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha")));
}

#[test]
fn sidebar_search_refresh_cannot_discard_an_accepted_append() {
    for refresh_after_load in [false, true] {
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut harness.app;
        app.set_search_query("shared".into());
        let results = |items| CoreEvent::SearchResults {
            collection: SidebarCollection::All,
            scope: SearchScope::All,
            query: "shared".into(),
            folder_id: None,
            language: None,
            items,
        };
        let alpha = test_summary("alpha", "Alpha", None, 4);
        let beta = test_summary("beta", "Beta", None, 9);
        app.apply_event(results(vec![alpha.clone(), beta]));
        assert!(app.select_paste("beta".into()));
        run_discovery_frame_with_modifiers(
            app,
            &ctx,
            vec![egui::Event::Paste("clip".into())],
            command_shift(),
        );
        run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("!".into())]);
        let refresh = results(vec![alpha]);
        let load = beta_loaded(app);
        let replies = if refresh_after_load {
            [load, refresh]
        } else {
            [refresh, load]
        };
        for reply in replies {
            app.apply_event(reply);
        }
        assert_eq!(app.pastes.len(), 1);
        run_discovery_frame_once(app, &ctx, vec![]);
        run_discovery_frame_once(app, &ctx, vec![]);

        assert_eq!(app.selected_id.as_deref(), Some("beta"));
        assert_eq!(app.active_snapshot(), "beta body\nclip!");
        assert!(app.pending_editor_open.is_none());
    }
}

#[test]
fn command_shift_v_during_a_switch_deferred_by_a_save_appends_to_the_chosen_paste() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    harness
        .app
        .all_pastes
        .push(test_summary("beta", "Beta", None, 9));
    harness.app.pastes = harness.app.all_pastes.clone().into();
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
    harness.app.reset_virtual_editor("alpha edited");
    harness.app.mark_dirty();
    assert!(harness.app.select_paste("beta".into()));
    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("beta"));
    drain_cmds(&harness);

    press_paste_into_editor(&mut harness, &ctx, "clip");

    assert_eq!(
        harness.app.active_snapshot(),
        "alpha edited",
        "the outgoing paste must not receive the text"
    );
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("beta"));
    let mut saved = Paste::new("alpha edited".into(), "Alpha".into());
    saved.id = "alpha".into();
    harness
        .app
        .apply_event(CoreEvent::PasteSaved { paste: saved });
    assert_eq!(harness.app.selected_id.as_deref(), Some("beta"));
    harness.app.apply_event(beta_loaded(&harness.app));
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());

    assert_eq!(harness.app.active_snapshot(), "beta body\nclip");
    assert!(harness.app.pending_editor_open.is_none());
    assert!(harness.app.virtual_editor_state.has_focus);
}

#[test]
fn pending_append_survives_a_failed_outgoing_save_until_the_user_retries() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut harness.app;
    app.all_pastes.push(test_summary("beta", "Beta", None, 9));
    app.pastes = app.all_pastes.clone().into();
    app.reset_virtual_editor("alpha edit");
    app.mark_dirty();
    assert!(app.select_paste("beta".into()));
    run_discovery_frame_with_modifiers(
        app,
        &ctx,
        vec![egui::Event::Paste("clip".into())],
        command_shift(),
    );
    app.apply_event(CoreEvent::Error {
        source: crate::backend::CoreErrorSource::SaveContent,
        message: "Save failed".into(),
    });
    assert_eq!(app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(app.pending_selection_id.as_deref(), Some("beta"));
    assert_eq!(app.active_snapshot(), "alpha edit");

    app.focus_editor_next = true;
    run_discovery_frame_once(
        app,
        &ctx,
        vec![
            egui::Event::Text("fixed ".into()),
            command_key_event(egui::Key::S),
        ],
    );
    let outgoing = "fixed alpha edit";
    assert!(harness.cmd_rx.try_iter().any(|command| matches!(
        command,
        CoreCmd::UpdatePasteVirtual { id, content, .. }
            if id == "alpha" && content == outgoing
    )));
    let mut saved = Paste::new(outgoing.into(), "Alpha".into());
    saved.id = "alpha".into();
    app.apply_event(CoreEvent::PasteSaved { paste: saved });
    assert_eq!(app.selected_id.as_deref(), Some("beta"));
    app.apply_event(beta_loaded(app));
    run_discovery_frame_once(app, &ctx, vec![]);

    assert_eq!(app.active_snapshot(), "beta body\nclip");
    assert!(app.pending_editor_open.is_none());
    // A Save following an edit to the outgoing draft only saves that repair.
    assert_eq!(app.save_status, SaveStatus::Dirty);
    assert!(!harness
        .cmd_rx
        .try_iter()
        .any(|cmd| matches!(cmd, CoreCmd::UpdatePasteVirtual { .. })));
}

#[test]
fn command_shift_v_pending_append_is_dropped_when_selection_moves_elsewhere() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    harness.app.selected_id = None;
    harness.app.selected_paste = None;
    harness.app.reset_virtual_editor("");
    harness
        .app
        .pastes
        .push(test_summary("beta", "Beta", None, 3));

    press_paste_into_editor(&mut harness, &ctx, "clip");
    assert!(harness.app.pending_editor_open.is_some());
    harness.app.select_paste("beta".into());
    harness.app.apply_event(beta_loaded(&harness.app));
    run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());

    assert!(harness.app.pending_editor_open.is_none());
    assert_eq!(harness.app.active_snapshot(), "beta body");
}

#[test]
fn command_shift_v_with_no_pastes_creates_one_and_replays_the_suffix() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    harness.app.selected_id = None;
    harness.app.selected_paste = None;
    harness.app.pastes.clear();
    harness.app.all_pastes.clear();
    harness.app.reset_virtual_editor("");

    let app = &mut harness.app;
    run_discovery_frame_once(
        app,
        &ctx,
        vec![
            egui::Event::ModifiersChanged(command_shift()),
            egui::Event::Paste("clip".into()),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            egui::Event::Text("!".into()),
            command_key_event(egui::Key::S),
        ],
    );
    let CoreCmd::CreatePaste {
        request_id,
        content,
    } = recv_cmd(&harness.cmd_rx)
    else {
        panic!("expected creation on an empty store");
    };
    assert_eq!(content, "clip");
    run_discovery_frame_once(app, &ctx, vec![]);
    let paste = Paste::new(content, "new".into());
    let created_id = paste.id.clone();
    finish_creation(app, &harness.cmd_rx, paste, Some(request_id));
    run_discovery_frame_once(app, &ctx, vec![]);
    assert_eq!(app.active_snapshot(), "clip!");
    assert!(
        matches!(recv_cmd(&harness.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == created_id)
    );
}

#[test]
fn command_shift_v_leaves_discovery_overlay_input_alone() {
    for overlay in ["palette", "picker", "help"] {
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        harness.app.reset_virtual_editor("original");
        match overlay {
            "palette" => harness.app.command_palette_open = true,
            "picker" => harness.app.open_paste_picker(),
            _ => harness.app.shortcut_help_open = true,
        }
        run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
        drain_cmds(&harness);

        press_paste_into_editor(&mut harness, &ctx, "clip");

        assert_eq!(harness.app.active_snapshot(), "original", "{overlay}");
        assert!(harness.app.pending_editor_open.is_none(), "{overlay}");
        assert!(
            !drain_cmds(&harness)
                .iter()
                .any(|cmd| matches!(cmd, CoreCmd::CreatePaste { .. })),
            "{overlay}"
        );
    }
}

/// Delivers a native batch and drains discovery slices without changing its modifiers.
fn native_batch(app: &mut LocalPasteApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    let passes = events.len() + app.deferred_discovery_events.len() + 2;
    run_full_update(app, ctx, events);
    for _ in 0..passes {
        if app.deferred_discovery_events.is_empty() {
            return;
        }
        run_full_update(app, ctx, vec![]);
    }
    assert!(app.deferred_discovery_events.is_empty());
}

#[test]
fn native_shift_paste_keeps_pressed_modifiers_after_same_batch_release() {
    for platform in [
        virtual_editor::PlatformFlavor::Mac,
        virtual_editor::PlatformFlavor::Other,
    ] {
        with_platform(platform, || {
            for owner in ["editor", "title", "search", "unfocused"] {
                let mut harness = make_app();
                let ctx = egui::Context::default();
                harness.app.reset_virtual_editor("café 🦀 original");
                harness.app.focus_editor_next = true;
                native_batch(&mut harness.app, &ctx, vec![]);
                harness
                    .app
                    .virtual_editor_state
                    .restore_selection(4, None, 15);
                if owner != "editor" {
                    harness.app.virtual_editor_state.has_focus = false;
                    ctx.memory_mut(|memory| {
                        memory.surrender_focus(egui::Id::new(VIRTUAL_EDITOR_ID));
                        if owner == "title" {
                            memory.request_focus(egui::Id::new(TITLE_INPUT_ID));
                        } else if owner == "search" {
                            memory.request_focus(egui::Id::new(SEARCH_INPUT_ID));
                        }
                    });
                }
                let name = harness.app.edit_name.clone();
                let tags = harness.app.edit_tags.clone();
                drain_cmds(&harness);
                native_batch(
                    &mut harness.app,
                    &ctx,
                    vec![
                        egui::Event::ModifiersChanged(command_shift()),
                        egui::Event::Paste("日本".into()),
                        egui::Event::ModifiersChanged(egui::Modifiers::NONE),
                    ],
                );
                let expected = if owner == "editor" {
                    "café日本 🦀 original"
                } else {
                    "café 🦀 original\n日本"
                };
                assert_eq!(
                    harness.app.active_snapshot(),
                    expected,
                    "{platform:?} {owner}"
                );
                assert_eq!(harness.app.edit_name, name);
                assert_eq!(harness.app.edit_tags, tags);
                assert_eq!(harness.app.search_query, "");
                assert!(!drain_cmds(&harness)
                    .iter()
                    .any(|cmd| matches!(cmd, CoreCmd::CreatePaste { .. })));
            }
        });
    }
}

#[test]
fn native_modifier_state_survives_batches_and_resets_before_plain_metadata_paste() {
    let mut harness = make_app();
    let ctx = egui::Context::default();
    harness.app.reset_virtual_editor("body");
    native_batch(
        &mut harness.app,
        &ctx,
        vec![egui::Event::ModifiersChanged(command_shift())],
    );
    native_batch(
        &mut harness.app,
        &ctx,
        vec![
            egui::Event::Paste("one".into()),
            egui::Event::Paste("two".into()),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        ],
    );
    assert_eq!(harness.app.active_snapshot(), "body\nonetwo");
    harness.app.virtual_editor_state.has_focus = false;
    ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(TITLE_INPUT_ID)));
    let name = harness.app.edit_name.clone();
    native_batch(
        &mut harness.app,
        &ctx,
        vec![
            egui::Event::ModifiersChanged(primary_command_modifiers()),
            egui::Event::Paste("title".into()),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        ],
    );
    assert_eq!(harness.app.active_snapshot(), "body\nonetwo");
    assert_eq!(harness.app.edit_name, format!("{name}title"));
}

#[test]
fn native_paste_marker_keeps_chord_across_each_discovery_dismissal() {
    for overlay in ["palette", "picker", "help"] {
        let mut harness = make_app();
        let ctx = egui::Context::default();
        harness.app.reset_virtual_editor("body");
        native_batch(&mut harness.app, &ctx, vec![]);
        match overlay {
            "palette" => harness.app.command_palette_open = true,
            "picker" => harness.app.paste_picker_open = true,
            _ => harness.app.shortcut_help_open = true,
        }
        harness.app.focus_discovery_input(&ctx);
        native_batch(&mut harness.app, &ctx, vec![]);
        native_batch(
            &mut harness.app,
            &ctx,
            vec![
                key_event(egui::Key::Escape, egui::Modifiers::NONE),
                egui::Event::ModifiersChanged(command_shift()),
                egui::Event::Paste("clip".into()),
                egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            ],
        );
        assert_eq!(harness.app.active_snapshot(), "body\nclip", "{overlay}");
        assert_eq!(harness.app.command_palette_query, "");
        assert_eq!(harness.app.paste_picker_query, "");
        assert_eq!(harness.app.shortcut_help_query, "");
    }
}

#[test]
fn mixed_native_paste_chords_in_one_batch_keep_separate_owners() {
    for shifted_first in [false, true] {
        let mut harness = make_app();
        let ctx = egui::Context::default();
        harness.app.reset_virtual_editor("body");
        native_batch(&mut harness.app, &ctx, vec![]);
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(TITLE_INPUT_ID)));
        let name = harness.app.edit_name.clone();
        let shift = command_shift();
        let plain = primary_command_modifiers();
        native_batch(
            &mut harness.app,
            &ctx,
            vec![
                egui::Event::ModifiersChanged(if shifted_first { shift } else { plain }),
                egui::Event::Paste("first".into()),
                egui::Event::ModifiersChanged(if shifted_first { plain } else { shift }),
                egui::Event::Paste("second".into()),
                egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            ],
        );
        if shifted_first {
            // The append focuses the editor, so the following plain paste follows it.
            assert_eq!(harness.app.active_snapshot(), "body\nfirstsecond");
            assert_eq!(harness.app.edit_name, name);
        } else {
            assert_eq!(harness.app.active_snapshot(), "body\nsecond");
            assert_eq!(harness.app.edit_name, format!("{name}first"));
        }
        assert_eq!(harness.app.edit_tags, "");
        assert!(!drain_cmds(&harness)
            .iter()
            .any(|cmd| matches!(cmd, CoreCmd::CreatePaste { .. })));
    }
}
