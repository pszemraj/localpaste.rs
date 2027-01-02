//! Native modifier ordering and clipboard routing across focus changes.

use super::*;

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
    assert_eq!(app.backend_recovery_text, "clip");
    assert!(!h.cmd_rx.try_iter().any(|cmd| matches!(
        cmd,
        CoreCmd::GetPaste { .. } | CoreCmd::UpdatePasteVirtual { .. }
    )));
}

#[test]
fn append_then_search_keeps_the_query_out_of_the_body_and_recovery_text() {
    for outcome in [
        "loaded",
        "save failed",
        "delayed load",
        "missing",
        "repair disconnect",
        "help disconnect",
        "held release",
        "delayed release",
        "delayed failure",
    ] {
        let disconnect = matches!(outcome, "repair disconnect" | "help disconnect");
        let failed_save = outcome == "save failed" || disconnect;
        let (mut h, replies) = make_app_with_event_tx();
        let app = &mut h.app;
        let ctx = egui::Context::default();
        app.all_pastes.push(test_summary("beta", "Beta", None, 9));
        app.pastes = app.all_pastes.clone().into();
        let output = run_discovery_frame_once(app, &ctx, vec![]);
        let help = rendered_label_center(&output, "Shortcuts (F1)");
        let held = matches!(outcome, "held release" | "delayed release");
        if held {
            native_batch(app, &ctx, primary_pointer_events(help, true));
        }
        let search = ctx
            .read_response(egui::Id::new(SEARCH_INPUT_ID))
            .unwrap()
            .rect
            .center();
        if failed_save {
            app.mark_dirty();
        }
        assert!(app.select_paste("beta".into()));
        // A reply can arrive before or after the GUI processes the click.
        if failed_save {
            assert!(matches!(
                recv_cmd(&h.cmd_rx),
                CoreCmd::UpdatePasteVirtual { .. }
            ));
            replies
                .send(CoreEvent::Error {
                    source: crate::backend::CoreErrorSource::SaveContent,
                    message: "write failed".into(),
                })
                .unwrap();
        } else {
            assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::GetPaste { .. }));
            if outcome == "loaded" {
                replies.send(beta_loaded(app)).unwrap();
            }
        }
        let mut batch = vec![
            egui::Event::ModifiersChanged(command_shift()),
            egui::Event::Paste("clip".into()),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            egui::Event::Text("!".into()),
        ];
        if disconnect {
            native_batch(app, &ctx, std::mem::take(&mut batch));
            assert!(app.repair_has_queued_input());
        } else if outcome == "delayed release" {
            native_batch(app, &ctx, std::mem::take(&mut batch));
        }
        // A release can finish a button press from before the initial
        // paste, or a new press while the failed switch awaits a retry.
        if outcome == "help disconnect" {
            native_batch(app, &ctx, primary_pointer_events(help, true));
        }
        if disconnect || held {
            drop(replies);
        }
        let help_query = held || outcome == "help disconnect";
        if help_query {
            batch.extend(primary_pointer_events(help, false));
        } else {
            batch.extend(primary_pointer_events(search, true));
            batch.extend(primary_pointer_events(search, false));
        }
        batch.push(egui::Event::Text("query".into()));
        native_batch(app, &ctx, batch);
        if help_query {
            assert!(app.shortcut_help_open);
            assert_eq!(app.backend_recovery_text, "clip!");
            assert_eq!(app.shortcut_help_query, "query");
            continue;
        }
        if outcome == "delayed failure" {
            app.apply_event(CoreEvent::PasteLoadFailed {
                id: "beta".into(),
                selection_epoch: app.active_buffer_epoch,
                message: "temporary read failure".into(),
            });
            run_frames(6, || run_discovery_frame_once(app, &ctx, vec![]));
            assert_eq!(app.search_query, "query", "late read failure");
            assert!(app.repair_has_queued_input());
            continue;
        }
        if outcome == "missing" {
            app.apply_event(CoreEvent::PasteSelectionMissing {
                id: "beta".into(),
                selection_epoch: app.active_buffer_epoch,
            });
            run_frames(6, || run_discovery_frame_once(app, &ctx, vec![]));
        }
        if matches!(outcome, "missing" | "repair disconnect") {
            assert_eq!(app.backend_recovery_text, "clip!");
            assert_eq!(app.search_query, "query");
            continue;
        }
        if outcome == "delayed load" {
            app.apply_event(beta_loaded(app));
            run_frames(6, || run_discovery_frame_once(app, &ctx, vec![]));
        }
        assert_eq!(app.search_query, "query");
        if failed_save {
            run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::S)]);
            app.apply_event(CoreEvent::PasteSaved {
                paste: app.selected_paste.clone().unwrap(),
            });
            app.apply_event(beta_loaded(app));
        }
        run_frames(4, || run_discovery_frame_once(app, &ctx, vec![]));
        assert_eq!(app.active_snapshot(), "beta body\nclip!");
    }
}

#[test]
fn activation_preserves_the_editor_selection_until_a_click_changes_the_paste_target() {
    for (before, after, expected) in [
        (None, None, ", world"),
        (Some(VIRTUAL_EDITOR_ID), None, "hello world,"),
        (Some(TITLE_INPUT_ID), None, "hello world\n,"),
        (None, Some(TITLE_INPUT_ID), ", world"),
    ] {
        let (mut harness, _events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.reset_virtual_editor("hello world");
        app.focus_editor_next = true;
        native_batch(app, &ctx, vec![]);
        app.virtual_editor_state.restore_selection(5, Some(0), 11);
        native_batch(app, &ctx, vec![egui::Event::WindowFocused(false)]);
        assert!(!app.virtual_editor_state.has_focus);
        let click = |id| {
            let pos = ctx.read_response(egui::Id::new(id)).unwrap().rect.center();
            let mut events = primary_pointer_events(pos, true);
            events.extend(primary_pointer_events(pos, false));
            events
        };
        let mut events = vec![egui::Event::WindowFocused(true)];
        if let Some(id) = before {
            events.extend(click(id));
        }
        events.extend([
            egui::Event::ModifiersChanged(command_shift()),
            egui::Event::Paste(",".into()),
            egui::Event::ModifiersChanged(egui::Modifiers::NONE),
        ]);
        if let Some(id) = after {
            events.extend(click(id));
        }
        native_batch(app, &ctx, events);
        assert_eq!(app.active_snapshot(), expected, "{before:?} {after:?}");
        assert_eq!(
            ctx.memory(|m| m.has_focus(egui::Id::new(TITLE_INPUT_ID))),
            after == Some(TITLE_INPUT_ID)
        );
        assert_eq!(app.edit_name, "Alpha");
    }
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
    use localpaste_core::env::{env_lock, EnvGuard};

    let mut harness = make_app();
    let log = harness._dir.path().join("paste.ndjson");
    harness.app.nav_probe = {
        let _lock = env_lock().lock().expect("env lock");
        let _log = EnvGuard::set("LOCALPASTE_NAV_PROBE_LOG", log.to_str().unwrap());
        nav_probe::NavProbe::from_env()
    };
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

    // Both queued appends arrive together. The later title paste is a fresh
    // event, and replaying the queued edits must not count them again.
    let counts: Vec<_> = std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .map(|frame| frame["native_paste_count"].as_u64().unwrap())
        .filter(|count| *count != 0)
        .collect();
    assert_eq!(counts, [2, 1]);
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
fn native_shift_paste_supersedes_an_older_paste_as_new_request() {
    for owner in ["editor", "search", "opening"] {
        for (cancel, late_reply) in [(false, false), (true, false), (true, true)] {
            let (mut h, _events) = make_app_with_event_tx();
            let app = &mut h.app;
            let ctx = egui::Context::default();
            app.focus_editor_next = owner == "editor";
            app.search_focus_requested = owner == "search";
            native_batch(app, &ctx, vec![]);
            app.request_paste_as_new(&ctx);
            if cancel {
                native_batch(
                    app,
                    &ctx,
                    vec![key_event(egui::Key::F1, egui::Modifiers::NONE)],
                );
                native_batch(
                    app,
                    &ctx,
                    vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
                );
                assert!(matches!(
                    app.paste_as_new_intent,
                    PasteAsNewIntent::Canceled(_)
                ));
            }
            if owner == "opening" {
                native_batch(app, &ctx, vec![command_key_event(egui::Key::N)]);
            }
            let mut events = Vec::new();
            if late_reply {
                events.push(egui::Event::Paste("stale".into()));
            }
            events.extend([
                egui::Event::ModifiersChanged(command_shift()),
                egui::Event::Paste("fresh".into()),
                egui::Event::ModifiersChanged(egui::Modifiers::NONE),
            ]);
            native_batch(app, &ctx, events);
            let expected = match owner {
                "editor" => "freshcontent",
                "search" => "content\nfresh",
                _ => {
                    let CoreCmd::CreatePaste {
                        request_id,
                        content,
                    } = recv_cmd(&h.cmd_rx)
                    else {
                        panic!("missing create");
                    };
                    finish_creation(
                        app,
                        &h.cmd_rx,
                        Paste::new(content, "New".into()),
                        Some(request_id),
                    );
                    native_batch(app, &ctx, vec![]);
                    "fresh"
                }
            };
            assert_eq!(
                app.active_snapshot(),
                expected,
                "owner={owner}, cancel={cancel}, late_reply={late_reply}"
            );
            assert_eq!(app.search_query, "");
            assert_eq!(app.paste_as_new_intent, PasteAsNewIntent::Idle);
            assert!(!h
                .cmd_rx
                .try_iter()
                .any(|cmd| matches!(cmd, CoreCmd::CreatePaste { .. })));
        }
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
