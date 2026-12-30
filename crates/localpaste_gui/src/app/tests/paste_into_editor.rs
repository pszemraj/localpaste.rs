//! `Ctrl/Cmd+Shift+V` inserts clipboard text into the open paste from any focus.

use super::*;

mod native;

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
                assert!(harness.app.virtual_editor_state.has_focus);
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
            "editor" | "deactivated" => "hello, world",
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
    for (existing, expected, busy) in [
        ("line one", "line one\nclip", false),
        ("line one\n", "line one\nclip", false),
        ("", "clip", false),
        ("line one", "line one\nclip", true),
    ] {
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        harness.app.selected_id = None;
        harness.app.selected_paste = None;
        harness.app.reset_virtual_editor("");

        let locks = harness.app.locks.clone();
        let mutation = busy.then(|| locks.begin_mutation(["alpha"], None).unwrap());
        press_paste_into_editor(&mut harness, &ctx, "clip");
        if busy {
            assert!(harness.app.repair_has_queued_input());
            assert!(harness.app.selected_id.is_none());
            drop(mutation);
            run_discovery_frame_once(
                &mut harness.app,
                &ctx,
                vec![command_key_event(egui::Key::S)],
            );
        }

        let cmds = drain_cmds(&harness);
        assert!(cmds
            .iter()
            .any(|cmd| matches!(cmd, CoreCmd::GetPaste { id, .. } if id == "alpha")));
        assert!(!cmds
            .iter()
            .any(|cmd| matches!(cmd, CoreCmd::CreatePaste { .. })));
        load_alpha(&mut harness.app, existing);
        run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());

        assert_eq!(harness.app.active_snapshot(), expected);
        assert!(harness.app.virtual_editor_state.has_focus);
        assert_eq!(harness.app.save_status, SaveStatus::Dirty);
        if busy {
            // Retry Save follows the append in its own input slice.
            run_discovery_frame_once(&mut harness.app, &ctx, Vec::new());
            assert!(
                matches!(recv_cmd(&harness.cmd_rx), CoreCmd::UpdatePasteVirtual { id, content } if id == "alpha" && content == expected)
            );
        }
        assert!(harness.app.pending_editor_open.is_none());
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
fn edits_before_a_same_batch_sidebar_click_stay_in_the_focused_editor() {
    for (event, expected) in [
        (egui::Event::Paste("clip ".into()), "clip alpha body"),
        (egui::Event::Text("x".into()), "xalpha body"),
        (
            egui::Event::Ime(egui::ImeEvent::Commit("字".into())),
            "字alpha body",
        ),
        (egui::Event::Cut, " body"),
        (
            key_event(egui::Key::Backspace, egui::Modifiers::NONE),
            " body",
        ),
    ] {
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
        if matches!(event, egui::Event::Cut | egui::Event::Key { .. }) {
            app.virtual_editor_state.restore_selection(5, Some(0), 10);
        }
        let modifiers = if matches!(event, egui::Event::Paste(_) | egui::Event::Cut) {
            primary_command_modifiers()
        } else {
            egui::Modifiers::NONE
        };
        let mut edit_and_click = vec![event];
        edit_and_click.extend(primary_pointer_events(beta, true));
        edit_and_click.extend(primary_pointer_events(beta, false));
        run_discovery_frame_with_modifiers(app, &ctx, edit_and_click, modifiers);
        run_discovery_frame_once(app, &ctx, vec![]);

        assert_eq!(
            app.pending_selection_id.as_deref(),
            Some("beta"),
            "{expected}"
        );
        assert!(
            harness.cmd_rx.try_iter().any(|command| matches!(
                command,
                CoreCmd::UpdatePasteVirtual { id, content, .. }
                    if id == "alpha" && content == expected
            )),
            "{expected}"
        );
    }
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
fn retry_a_failed_target_read_without_losing_or_redirecting_input() {
    for append in [true, false] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut h.app;
        if append {
            select_and_append(app, &ctx);
            run_discovery_frame_once(app, &ctx, vec![]);
        } else {
            app.create_new_paste();
            let CoreCmd::CreatePaste { request_id, .. } = recv_cmd(&h.cmd_rx) else {
                panic!("expected New")
            };
            let mut paste = Paste::new(String::new(), "Beta".into());
            paste.id = "beta".into();
            app.apply_event(CoreEvent::PasteCreated {
                paste,
                request_id: Some(request_id),
            });
        }
        let CoreCmd::GetPaste {
            id,
            selection_epoch,
        } = recv_cmd(&h.cmd_rx)
        else {
            panic!("expected target read")
        };
        assert_eq!(id, "beta");
        run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("x".into())]);
        app.apply_event(CoreEvent::PasteLoadFailed {
            id,
            selection_epoch,
            message: "temporary read failure".into(),
        });
        assert!(!app.locks.is_locked("beta").unwrap());
        assert!(app.repair_has_queued_input());
        app.apply_event(CoreEvent::PasteList {
            items: app.all_pastes.clone(),
        });
        run_discovery_frame_once(
            app,
            &ctx,
            vec![key_event(egui::Key::Backspace, egui::Modifiers::NONE)],
        );
        run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("!".into())]);
        assert!(h.cmd_rx.is_empty());
        run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::S)]);
        let CoreCmd::GetPaste {
            id,
            selection_epoch: retry,
        } = recv_cmd(&h.cmd_rx)
        else {
            panic!("expected retry")
        };
        assert_eq!(id, "beta");
        assert_ne!(retry, selection_epoch);
        assert!(app.locks.is_locked("beta").unwrap());
        app.apply_event(beta_loaded(app));
        run_frames(6, || run_discovery_frame_once(app, &ctx, vec![]));
        let expected = if append {
            "beta body\nclip!"
        } else {
            "beta body!"
        };
        assert_eq!(app.active_snapshot(), expected);
        assert!(
            matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual {id,content} if id == "beta" && content == expected)
        );
    }
}

#[test]
fn missing_append_target_does_not_redirect_the_clipboard_to_the_first_row() {
    let (mut h, replies) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut h.app;
    select_and_append(app, &ctx);
    assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::GetPaste { id, .. } if id == "beta"));
    replies
        .send(CoreEvent::PasteSelectionMissing {
            id: "beta".into(),
            selection_epoch: app.active_buffer_epoch,
        })
        .unwrap();
    run_discovery_frame_once(app, &ctx, vec![]);
    assert!(app.pending_editor_open.is_none());
    assert!(app.selected_id.is_none());
    assert!(!h.cmd_rx.try_iter().any(|cmd| matches!(
        cmd,
        CoreCmd::GetPaste { .. } | CoreCmd::UpdatePasteVirtual { .. }
    )));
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
    for order in ["before load", "after load", "same frame", "already loaded"] {
        let (mut harness, events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut harness.app;
        app.set_search_query("shared".into());
        app.search_last_input_at = Some(Instant::now() - SEARCH_DEBOUNCE);
        app.maybe_dispatch_search(SearchSurface::Sidebar);
        assert!(matches!(
            recv_cmd(&harness.cmd_rx),
            CoreCmd::SearchPastes { .. }
        ));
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
        assert_eq!(app.pastes.len(), 2);
        assert!(app.select_paste("beta".into()));
        if order == "already loaded" {
            app.apply_event(beta_loaded(app));
        }
        if matches!(order, "same frame" | "already loaded") {
            app.search_focus_requested = true;
            run_discovery_frame_once(app, &ctx, vec![]);
            assert!(ctx.egui_wants_keyboard_input());
            assert!(!app.editor_owns_paste(&ctx));
            events.send(results(vec![alpha.clone()])).unwrap();
        }
        run_discovery_frame_with_modifiers(
            app,
            &ctx,
            vec![egui::Event::Paste("clip".into())],
            command_shift(),
        );
        if matches!(order, "same frame" | "already loaded") {
            assert_eq!(app.pastes[0].id, "alpha");
            assert_eq!(app.pastes.len(), 1);
            assert_eq!(app.selected_id.as_deref(), Some("beta"), "{order}");
        }
        run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("!".into())]);
        let refresh = results(vec![alpha]);
        let load = beta_loaded(app);
        match order {
            "before load" => {
                app.apply_event(refresh);
                app.apply_event(load);
            }
            "after load" => {
                app.apply_event(load);
                app.apply_event(refresh);
            }
            "same frame" => app.apply_event(load),
            _ => {}
        }
        assert_eq!(app.pastes.len(), 1);
        assert_eq!(app.query_perf.search_results_applied, 2);
        run_discovery_frame_once(app, &ctx, vec![]);
        run_discovery_frame_once(app, &ctx, vec![]);

        assert_eq!(app.selected_id.as_deref(), Some("beta"), "{order}");
        assert_eq!(app.active_snapshot(), "beta body\nclip!", "{order}");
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
