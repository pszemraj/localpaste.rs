//! Shutdown-flush command emission tests.

use super::*;

#[test]
fn on_exit_flushes_dirty_content_and_metadata() {
    enum Exit {
        Ordinary,
        History,
        Diff,
        StaleAcks,
        MissingAcks,
        RevertedTags,
    }

    for (case, body, title) in [
        (Exit::Ordinary, "exit-save-content", "exit-name"),
        (Exit::History, "overlay-exit-content", "overlay-exit-name"),
        (Exit::Diff, "overlay-exit-content", "overlay-exit-name"),
        (Exit::StaleAcks, "exit-newer-content", "new-name"),
        (Exit::MissingAcks, "shutdown-final-content", "shutdown-name"),
        (Exit::RevertedTags, "shutdown-cleared-tags", "shutdown-name"),
    ] {
        let (mut harness, evt_tx) = make_app_with_event_tx();
        let app = &mut harness.app;
        set_active_content(app, body);
        app.save_status = SaveStatus::Dirty;
        app.last_edit_at = Some(Instant::now());
        app.edit_name = title.into();
        app.edit_language = Some("rust".into());
        app.edit_language_is_manual = true;
        app.edit_tags = "one, two".into();
        app.metadata_dirty = true;
        let locks = app.locks.clone();
        match case {
            Exit::Ordinary => {
                locks
                    .acquire("alpha", &app.lock_owner_id)
                    .expect("acquire alpha lock");
            }
            Exit::History => app.version_ui.history_modal_open = true,
            Exit::Diff => app.version_ui.diff_modal_open = true,
            Exit::StaleAcks | Exit::MissingAcks | Exit::RevertedTags => {
                if matches!(case, Exit::RevertedTags) {
                    app.edit_tags.clear();
                }
                app.save_request_revision = None;
                app.metadata_save_request = Some(MetadataDraftSnapshot {
                    edit_at: None,
                    includes_body: false,
                    name: "old-name".into(),
                    language: None,
                    language_is_manual: false,
                    tags_csv: if matches!(case, Exit::RevertedTags) {
                        "removed".into()
                    } else {
                        String::new()
                    },
                });
            }
        }
        app.save_in_flight = matches!(
            case,
            Exit::StaleAcks | Exit::MissingAcks | Exit::RevertedTags
        );
        app.metadata_save_in_flight = app.save_in_flight;
        if matches!(case, Exit::StaleAcks) {
            std::thread::spawn(move || {
                let mut stale_content = Paste::new("stale-content".into(), "Alpha".into());
                stale_content.id = "alpha".into();
                let _ = evt_tx.send(CoreEvent::PasteSaved {
                    paste: stale_content,
                });

                let mut stale_meta = Paste::new("stale-content".into(), "old-name".into());
                stale_meta.id = "alpha".into();
                stale_meta.language = None;
                stale_meta.language_is_manual = false;
                stale_meta.tags = Vec::new();
                let _ = evt_tx.send(CoreEvent::PasteMetaSaved { paste: stale_meta });
            });
        } else {
            drop(evt_tx);
        }

        eframe::App::on_exit(app);
        let metadata_cmd = recv_cmd(&harness.cmd_rx);
        let CoreCmd::UpdatePasteMeta {
            content: Some(content),
            id,
            name,
            language,
            language_is_manual,
            folder_id,
            tags,
        } = metadata_cmd
        else {
            panic!("expected shutdown metadata save, got {metadata_cmd:?}");
        };
        assert_eq!(id, "alpha");
        assert_eq!(content.to_string(), body);
        assert_eq!(name.as_deref(), Some(title));
        assert_eq!(language.as_deref(), Some("rust"));
        assert_eq!(language_is_manual, Some(true));
        assert!(folder_id.is_none());
        if matches!(case, Exit::RevertedTags) {
            assert_eq!(tags, Some(Vec::new()));
        } else {
            assert_eq!(tags, Some(vec!["one".to_string(), "two".to_string()]));
        }
        drop(harness);
        if matches!(case, Exit::Ordinary) {
            assert!(
                !locks.is_locked("alpha").expect("is_locked"),
                "drop should release the selected paste lock"
            );
        }
    }
}

fn seeded_shutdown_backend(app: &LocalPasteApp) -> (TempDir, String, BackendHandle, Paste) {
    let dir = TempDir::new().expect("temp dir");
    let path = dir.path().join("db").to_string_lossy().into_owned();
    let db = Database::new(&path).expect("db");
    let mut paste = Paste::new("existing".into(), "Alpha".into());
    paste.id = "alpha".into();
    db.pastes.create(&paste).expect("create alpha");
    let backend = crate::backend::spawn_backend_with_locks_and_owner(
        db,
        10 * 1024 * 1024,
        app.locks.clone(),
        app.lock_owner_id.clone(),
    );
    (dir, path, backend, paste)
}

fn native_close_input(events: Vec<egui::Event>) -> egui::RawInput {
    let mut input = egui::RawInput {
        screen_rect: Some(virtual_editor_focus_support::screen_rect()),
        events,
        ..Default::default()
    };
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .expect("root viewport")
        .events
        .push(egui::ViewportEvent::Close);
    input
}

#[cfg(target_os = "macos")]
#[test]
fn application_quit_replies_to_appkit_after_the_close_guard_decides() {
    for pending in ["clean", "backup", "failed save"] {
        let (mut harness, replies) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.backup_pending = pending == "backup";
        if pending == "failed save" {
            set_active_content(app, "keep this");
            app.mark_dirty();
        }
        let decision = crate::native_quit::test_quit(|| {
            let output = run_full_update_with_input(app, &ctx, native_close_input(vec![]));
            let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
            assert!(commands.contains(&egui::ViewportCommand::CancelClose));
            assert!(!commands.contains(&egui::ViewportCommand::Close));
            if pending == "failed save" {
                assert!(app.deferred_close_started_at.is_some());
                replies
                    .send(CoreEvent::Error {
                        source: crate::backend::CoreErrorSource::SaveContent,
                        message: "write failed".into(),
                    })
                    .unwrap();
                run_discovery_frame_once(app, &ctx, vec![]);
                assert_eq!(app.active_snapshot(), "keep this");
            }
        });
        assert_eq!(decision, Some(pending == "clean"), "{pending}");
        assert!(app.deferred_close_started_at.is_none());
    }
}

fn save_on_exit_and_reopen(mut harness: TestHarness, path: &str) -> Paste {
    eframe::App::on_exit(&mut harness.app);
    drop(harness);
    Database::new(path)
        .expect("reopen db")
        .pastes
        .get("alpha")
        .expect("read alpha")
        .expect("alpha")
}

#[test]
fn on_exit_saves_input_accepted_while_its_paste_loads() {
    for case in [
        "append",
        "picker text",
        "picker paste",
        "picker cut",
        "append then picker text",
    ] {
        let mut harness = make_app();
        let (_dir, db_path, backend, _alpha) = seeded_shutdown_backend(&harness.app);
        harness.app.clear_selection();
        harness.app.backend = backend;
        let ctx = egui::Context::default();

        // No frame runs between accepting the input and exit, so the load
        // reply is still queued when the shutdown flush starts.
        let expected = match case {
            "append" => {
                harness.app.paste_into_editor(&ctx, vec!["appended".into()]);
                "existing\nappended"
            }
            _ => {
                // An append queued before the picker opens the same paste applies
                // ahead of the input the picker retains, as it does in a frame.
                if case.starts_with("append") {
                    harness.app.paste_into_editor(&ctx, vec!["A".into()]);
                }
                harness.app.open_palette_selection("alpha".into());
                let (events, expected) = match case {
                    "picker text" => (vec![egui::Event::Text("typed ".into())], "typed existing"),
                    "picker paste" => (
                        vec![egui::Event::Paste("pasted ".into())],
                        "pasted existing",
                    ),
                    "picker cut" => (
                        vec![command_key_event(egui::Key::A), egui::Event::Cut],
                        "existing",
                    ),
                    _ => (vec![egui::Event::Text("B".into())], "existing\nAB"),
                };
                let mut input = egui::RawInput {
                    events,
                    ..Default::default()
                };
                harness.app.stage_discovery_input(&ctx, &mut input);
                assert!(
                    input.events.is_empty(),
                    "{case}: the opening paste holds the input"
                );
                expected
            }
        };
        assert!(
            harness.app.selected_paste.is_none(),
            "{case}: the paste is still loading"
        );

        let saved = save_on_exit_and_reopen(harness, &db_path);
        assert_eq!(saved.content, expected, "{case}");
    }
}

fn await_saved_close(app: &mut LocalPasteApp, ctx: &egui::Context) {
    let deadline = Instant::now() + SHUTDOWN_SAVE_FLUSH_TIMEOUT;
    while Instant::now() < deadline {
        let output = run_discovery_frame_once(app, ctx, vec![]);
        if output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close)
        {
            assert_eq!(app.draft_status(), SaveStatus::Saved);
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("close never resumed after saving");
}

#[test]
fn native_close_keeps_failed_body_or_metadata_available_for_repair() {
    for (metadata, disconnect, combined) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (true, true, true),
    ] {
        let (mut harness, replies) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        if metadata {
            app.edit_tags = "waiting".into();
            if combined {
                app.edit_language = Some("rust".into());
                app.edit_language_is_manual = true;
            }
            app.refresh_metadata_dirty();
        }
        if !metadata || combined {
            set_active_content(app, "oversize");
            app.mark_dirty();
        }
        assert_eq!(app.draft_status(), SaveStatus::Dirty);
        let output = run_full_update_with_input(app, &ctx, native_close_input(vec![]));
        assert!(output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose));
        assert_eq!(app.draft_status(), SaveStatus::Saving);
        let replies = if disconnect {
            drop(replies);
            None
        } else {
            replies
                .send(CoreEvent::Error {
                    source: if metadata {
                        crate::backend::CoreErrorSource::SaveMetadata
                    } else {
                        crate::backend::CoreErrorSource::SaveContent
                    },
                    message: "write failed".into(),
                })
                .unwrap();
            Some(replies)
        };
        let output = run_discovery_frame_once(app, &ctx, vec![]);
        assert!(!app.save_in_flight && !app.metadata_save_in_flight);
        assert!(!output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::Close));
        assert!(app.deferred_close_started_at.is_none());
        assert_eq!(app.draft_status(), SaveStatus::Dirty);
        assert!(app.save_failed);
        if metadata {
            assert_eq!(app.edit_tags, "waiting");
        }
        if !metadata || combined {
            assert_eq!(app.active_snapshot(), "oversize");
        }
        if let Some(replies) = replies.filter(|_| !metadata) {
            // A second application quit request must go through the guard
            // again, even after a failed close left the same draft open.
            let retry = run_full_update_with_input(app, &ctx, native_close_input(vec![]));
            assert!(retry.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose));
            replies
                .send(CoreEvent::Error {
                    source: crate::backend::CoreErrorSource::SaveContent,
                    message: "still too large".into(),
                })
                .unwrap();
            let _ = run_discovery_frame_once(app, &ctx, vec![]);
            assert_eq!(app.active_snapshot(), "oversize");
            assert!(app.deferred_close_started_at.is_none());
        }
        let saved = app.selected_paste.clone().unwrap();
        for label in ["Discard edits…", "Discard unsaved edits"] {
            let output = run_discovery_frame_once(app, &ctx, vec![]);
            assert_eq!(app.draft_status(), SaveStatus::Dirty);
            let position = rendered_label_center(&output, label);
            click_primary(position, None, |events| {
                run_discovery_frame_once(app, &ctx, events)
            });
        }
        assert_eq!(app.active_snapshot(), saved.content);
        assert_eq!(app.edit_tags, saved.tags.join(", "));
        assert_eq!(app.draft_status(), SaveStatus::Saved);
        assert!(!app.save_failed);
        let output = run_full_update_with_input(app, &ctx, native_close_input(vec![]));
        assert!(!output.viewport_output[&egui::ViewportId::ROOT]
            .commands
            .contains(&egui::ViewportCommand::CancelClose));
    }
}

#[test]
fn native_close_drains_ordered_discovery_input_before_persisting() {
    for (title_focus, query_text) in [(false, ""), (true, ""), (false, "query"), (true, "query")] {
        let mut harness = make_app();
        let (_dir, db_path, backend, alpha) = seeded_shutdown_backend(&harness.app);
        harness.app.backend = backend;
        harness.app.apply_event(CoreEvent::PasteLoaded {
            paste: alpha,
            selection_epoch: harness.app.active_buffer_epoch,
        });
        let ctx = egui::Context::default();
        harness.app.focus_editor_next = !title_focus;
        let _ = run_discovery_frame_once(&mut harness.app, &ctx, vec![]);
        if title_focus {
            ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(TITLE_INPUT_ID)));
            let _ = run_discovery_frame_once(&mut harness.app, &ctx, vec![]);
        } else {
            let end = harness.app.virtual_editor_buffer.len_chars();
            harness.app.virtual_editor_state.set_cursor(end, end);
        }

        // eframe renders one frame for a native Close, then exits unless that
        // frame emits CancelClose. Repaints alone cannot drain an input suffix.
        let mut events = vec![
            egui::Event::Text("head".into()),
            key_event(egui::Key::F1, egui::Modifiers::NONE),
        ];
        if !query_text.is_empty() {
            events.push(egui::Event::Text(query_text.into()));
        }
        events.extend([
            key_event(egui::Key::F1, egui::Modifiers::NONE),
            egui::Event::Text("tail".into()),
        ]);
        // A hidden eframe tick retains the entire unrendered input batch.
        // Running another hook on show must not move F1 ahead of "head".
        let mut hidden = native_close_input(events);
        hidden
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .occluded = Some(true);
        harness.app.raw_input_hook(&ctx, &mut hidden);
        let _ = ctx.run_logic(&hidden, |ctx| {
            harness.app.logic(ctx, &mut eframe::Frame::_new_kittest())
        });
        assert!(harness.app.deferred_discovery_events.is_empty());
        let output =
            run_full_update_with_input(&mut harness.app, &ctx, native_close_input(hidden.events));
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose),
            "native close must wait for accepted input; title_focus={title_focus}"
        );
        assert!(!harness.app.deferred_discovery_events.is_empty());

        await_saved_close(&mut harness.app, &ctx);
        assert!(harness.app.deferred_discovery_events.is_empty());
        assert_eq!(harness.app.shortcut_help_query, query_text);
        let saved = save_on_exit_and_reopen(harness, &db_path);
        assert_eq!(
            saved.content,
            if title_focus {
                "existing"
            } else {
                "existingheadtail"
            }
        );
        assert_eq!(
            saved.name,
            if title_focus {
                "Alphaheadtail"
            } else {
                "Alpha"
            }
        );
    }
}

#[test]
fn native_close_cannot_outlive_a_failed_transition() {
    for failure in ["restore", "disconnect", "outgoing save", "create"] {
        let (mut harness, events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        if failure == "create" {
            app.create_new_paste_with_content("only copy".into());
            let CoreCmd::CreatePaste {
                request_id,
                content,
            } = recv_cmd(&harness.cmd_rx)
            else {
                panic!("missing create");
            };
            let output = run_full_update_with_input(app, &ctx, native_close_input(vec![]));
            assert!(output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose));
            assert!(app.deferred_close_started_at.is_some());
            events
                .send(CoreEvent::PasteCreateFailed {
                    request_id,
                    content,
                    message: "disk full".into(),
                })
                .unwrap();
        } else if failure == "outgoing save" {
            app.mark_dirty();
            app.create_new_paste();
            let CoreCmd::CreatePaste { request_id, .. } = recv_cmd(&harness.cmd_rx) else {
                panic!("missing create");
            };
            app.apply_event(CoreEvent::PasteCreated {
                request_id: Some(request_id),
                paste: Paste::new(String::new(), "New".into()),
            });
            events
                .send(CoreEvent::Error {
                    source: crate::backend::CoreErrorSource::SaveContent,
                    message: "save failed".into(),
                })
                .unwrap();
        } else {
            app.version_ui.history_restore_in_flight_paste_id = Some("alpha".into());
            if failure == "disconnect" {
                drop(events);
            } else {
                events
                    .send(CoreEvent::PasteVersionRestoreFailed {
                        id: "alpha".into(),
                        message: "restore failed".into(),
                    })
                    .unwrap();
            }
        }
        let input = native_close_input(if failure == "outgoing save" {
            vec![egui::Event::Text("keep me".into())]
        } else {
            Vec::new()
        });
        let output = run_full_update_with_input(app, &ctx, input);
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert!(
            commands.contains(&egui::ViewportCommand::CancelClose),
            "{failure}"
        );
        assert!(
            !commands.contains(&egui::ViewportCommand::Close),
            "{failure}"
        );
        assert!(app.deferred_close_started_at.is_none(), "{failure}");
        assert_eq!(
            app.has_queued_editor_input(),
            matches!(failure, "outgoing save" | "create")
        );
        if failure == "create" {
            assert!(app.repair_has_queued_input());
            run_discovery_frame_once(
                app,
                &ctx,
                vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
            );
            assert!(!app.has_queued_editor_input());
            assert_eq!(app.active_snapshot(), "content");
        }
    }
}

#[test]
fn failed_blank_new_allows_close_until_typing_starts() {
    for typed in [false, true] {
        let (mut harness, events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.create_new_paste();
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&harness.cmd_rx)
        else {
            panic!("missing create");
        };
        events
            .send(CoreEvent::PasteCreateFailed {
                request_id,
                content,
                message: "disk full".into(),
            })
            .unwrap();
        run_discovery_frame_once(app, &ctx, vec![egui::Event::WindowFocused(false)]);
        run_discovery_frame_once(app, &ctx, vec![egui::Event::WindowFocused(true)]);
        let input = typed
            .then(|| egui::Event::Text("new draft".into()))
            .into_iter()
            .collect();
        let output = run_full_update_with_input(app, &ctx, native_close_input(input));
        let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        assert_eq!(
            commands.contains(&egui::ViewportCommand::CancelClose),
            typed
        );
        assert_eq!(app.has_queued_editor_input(), typed);
        assert!(app.deferred_close_started_at.is_none());
        assert_eq!(app.active_snapshot(), "content");
    }
}

#[test]
fn minimized_close_honors_pending_work_without_a_ui_pass() {
    for work in [
        "backup",
        "restore",
        "input",
        "native text",
        "native paste",
        "native IME",
        "title Ctrl+H",
        "return from help then Ctrl+H",
        "pending title focus then Ctrl+H",
        "title press then Ctrl+H",
        "tags Ctrl+U",
        "tags Ctrl+W",
        "title Ctrl+K",
        "palette command",
        "search Ctrl+H",
        "body Ctrl+H",
        "armed",
        "navigation",
        "tab",
        "shift-tab",
        "indent",
        "clean",
    ] {
        let (mut harness, _events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        let mut input = native_close_input(Vec::new());
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .minimized = Some(true);
        match work {
            "backup" => app.backup_pending = true,
            "restore" => app.version_ui.history_restore_in_flight_paste_id = Some("alpha".into()),
            "navigation" => input
                .events
                .push(key_event(egui::Key::ArrowLeft, egui::Modifiers::NONE)),
            "tab" | "shift-tab" | "indent" => {
                let id = if work == "indent" {
                    VIRTUAL_EDITOR_ID
                } else {
                    TITLE_INPUT_ID
                };
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(id)));
                let modifiers = if work == "shift-tab" {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                };
                input.events.push(key_event(egui::Key::Tab, modifiers));
            }
            "armed" => {
                app.deferred_close_started_at = Some(Instant::now() - SHUTDOWN_SAVE_FLUSH_TIMEOUT);
                input
                    .viewports
                    .get_mut(&egui::ViewportId::ROOT)
                    .unwrap()
                    .events
                    .clear();
            }
            "native text" => input.events.push(egui::Event::Text("queued".into())),
            "native paste" => input.events.push(egui::Event::Paste("queued".into())),
            "native IME" => input
                .events
                .push(egui::Event::Ime(egui::ImeEvent::Commit("字".into()))),
            "pending title focus then Ctrl+H" => {
                app.discovery_focus_restore =
                    Some((egui::Id::new(TITLE_INPUT_ID), ctx.cumulative_pass_nr()));
                input
                    .events
                    .push(key_event(egui::Key::H, egui::Modifiers::CTRL));
            }
            "return from help then Ctrl+H" => {
                app.shortcut_help_open = true;
                app.discovery_return_focus = Some(egui::Id::new(TITLE_INPUT_ID));
                input.events = vec![
                    key_event(egui::Key::F1, egui::Modifiers::NONE),
                    key_event(egui::Key::H, egui::Modifiers::CTRL),
                ];
            }
            "title press then Ctrl+H" => {
                run_discovery_frame_once(app, &ctx, vec![]);
                let pos = ctx
                    .read_response(egui::Id::new(TITLE_INPUT_ID))
                    .expect("title is rendered")
                    .rect
                    .center();
                input.events = primary_pointer_events(pos, true);
                input
                    .events
                    .push(key_event(egui::Key::H, egui::Modifiers::CTRL));
            }
            "title Ctrl+H" | "tags Ctrl+U" | "tags Ctrl+W" | "title Ctrl+K" | "palette command"
            | "search Ctrl+H" | "body Ctrl+H" => {
                let (id, key) = match work {
                    "tags Ctrl+U" => (PROPERTIES_TAGS_INPUT_ID, egui::Key::U),
                    "tags Ctrl+W" => (PROPERTIES_TAGS_INPUT_ID, egui::Key::W),
                    "title Ctrl+K" | "palette command" => (TITLE_INPUT_ID, egui::Key::K),
                    "search Ctrl+H" => (SEARCH_INPUT_ID, egui::Key::H),
                    "body Ctrl+H" => (VIRTUAL_EDITOR_ID, egui::Key::H),
                    _ => (TITLE_INPUT_ID, egui::Key::H),
                };
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(id)));
                input.events.push(if work == "palette command" {
                    command_key_event(key)
                } else {
                    key_event(key, egui::Modifiers::CTRL)
                });
            }
            "clean" => input.events.push(egui::Event::WindowFocused(false)),
            _ => {
                app.create_new_paste();
                input.events.push(egui::Event::Text("queued".into()));
            }
        }
        app.raw_input_hook(&ctx, &mut input);
        let output = ctx.run_logic(&input, |ctx| {
            app.logic(ctx, &mut eframe::Frame::_new_kittest());
        });
        assert_eq!(
            output
                .viewport_commands
                .get(&egui::ViewportId::ROOT)
                .is_some_and(|commands| commands.contains(&egui::ViewportCommand::CancelClose)),
            !matches!(
                work,
                "clean"
                    | "navigation"
                    | "tab"
                    | "shift-tab"
                    | "palette command"
                    | "search Ctrl+H"
                    | "body Ctrl+H"
            ),
            "{work}"
        );
        assert!(app.deferred_close_started_at.is_none());
    }
}

#[test]
fn native_close_is_canceled_when_a_queued_editor_fails() {
    for failure in ["content", "metadata", "load", "missing", "disconnect"] {
        for same_frame in [false, true] {
            let (mut harness, events) = make_app_with_event_tx();
            let ctx = egui::Context::default();
            let app = &mut harness.app;
            if failure == "content" {
                app.mark_dirty();
            } else if failure == "metadata" {
                app.edit_tags = "pending".into();
                app.refresh_metadata_dirty();
            }
            app.open_palette_selection("picked".into());
            let input = || native_close_input(vec![egui::Event::Text("queued".into())]);
            if !same_frame {
                run_full_update_with_input(app, &ctx, input());
                assert!(app.deferred_close_started_at.is_some());
            }
            let selection_epoch = app.active_buffer_epoch;
            if failure == "disconnect" {
                drop(events);
            } else {
                events
                    .send(match failure {
                        "content" | "metadata" => CoreEvent::Error {
                            source: if failure == "content" {
                                crate::backend::CoreErrorSource::SaveContent
                            } else {
                                crate::backend::CoreErrorSource::SaveMetadata
                            },
                            message: "save failed".into(),
                        },
                        "load" => CoreEvent::PasteLoadFailed {
                            id: "picked".into(),
                            selection_epoch,
                            message: "load failed".into(),
                        },
                        _ => CoreEvent::PasteSelectionMissing {
                            id: "picked".into(),
                            selection_epoch,
                        },
                    })
                    .unwrap();
            }
            let output = if same_frame {
                run_full_update_with_input(app, &ctx, input())
            } else {
                run_discovery_frame_once(app, &ctx, vec![])
            };
            let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
            assert!(
                !commands.contains(&egui::ViewportCommand::Close),
                "{failure}"
            );
            assert!(
                !same_frame || commands.contains(&egui::ViewportCommand::CancelClose),
                "{failure}"
            );
            assert!(app.deferred_close_started_at.is_none());
            assert!(app.pending_editor_open.is_none());
        }
    }
}

#[test]
fn native_close_drains_loading_editor_input_before_saving() {
    for (stalled_load, cut) in [(false, true), (true, true), (false, false), (true, false)] {
        let (mut harness, _event_tx) = make_app_with_event_tx();
        let (_dir, db_path, backend, alpha) = seeded_shutdown_backend(&harness.app);
        harness.app.clear_selection();
        let ctx = egui::Context::default();
        let events = if cut {
            harness.app.open_palette_selection("alpha".into());
            vec![command_key_event(egui::Key::A), egui::Event::Cut]
        } else {
            harness.app.paste_into_editor(&ctx, vec!["tail".into()]);
            vec![egui::Event::Text("!".into())]
        };
        let output = run_full_update_with_input(&mut harness.app, &ctx, native_close_input(events));
        assert!(
            output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose),
            "native close must wait for input retained with an outstanding load"
        );
        assert!(harness.app.selected_paste.is_none());

        if stalled_load {
            harness.app.deferred_close_started_at =
                Some(Instant::now() - SHUTDOWN_SAVE_FLUSH_TIMEOUT - Duration::from_millis(1));
            let output = run_discovery_frame_once(&mut harness.app, &ctx, vec![]);
            assert!(output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose));
            assert!(harness.app.deferred_close_started_at.is_none());
            if cut {
                assert_eq!(
                    harness
                        .app
                        .pending_editor_open
                        .as_ref()
                        .expect("retained input")
                        .input_batches,
                    VecDeque::from([EditorInputBatch::Native(vec![
                        command_key_event(egui::Key::A),
                        egui::Event::Cut
                    ])]),
                    "canceling close must preserve the accepted commands"
                );
            } else {
                assert!(harness.app.pending_editor_open.is_some());
            }
        }

        harness.app.backend = backend;
        harness.app.apply_event(CoreEvent::PasteLoaded {
            paste: alpha,
            selection_epoch: harness.app.active_buffer_epoch,
        });
        let output = run_discovery_frame_once(&mut harness.app, &ctx, vec![]);
        if cut {
            assert!(output.platform_output.commands.iter().any(|command| {
                matches!(command, egui::OutputCommand::CopyText(text) if text == "existing")
            }));
        }
        let close_commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
        if stalled_load {
            assert!(!close_commands.contains(&egui::ViewportCommand::Close));
            // Once a stalled close was canceled, loading finishes without an
            // unexpected later exit. The user can issue a fresh close normally.
            let output =
                run_full_update_with_input(&mut harness.app, &ctx, native_close_input(vec![]));
            assert!(output.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose));
        } else {
            assert!(!close_commands.contains(&egui::ViewportCommand::Close));
        }
        await_saved_close(&mut harness.app, &ctx);
        let saved = save_on_exit_and_reopen(harness, &db_path);
        assert_eq!(saved.content, if cut { "" } else { "existing\ntail!" });
    }
}

#[test]
fn exit_before_creation_ack_persists_the_retained_paste_once() {
    let mut harness = make_app();
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("db").to_string_lossy().into_owned();
    let db = Database::new(&path).unwrap();
    let app = &mut harness.app;
    app.clear_selection();
    app.backend = crate::backend::spawn_backend_with_locks_and_owner(
        db,
        10 * 1024 * 1024,
        app.locks.clone(),
        app.lock_owner_id.clone(),
    );
    app.create_new_paste_with_content("first".into());
    let mut input = egui::RawInput {
        events: vec![egui::Event::Paste("second".into())],
        ..Default::default()
    };
    app.stage_discovery_input(&egui::Context::default(), &mut input);
    assert!(input.events.is_empty());
    eframe::App::on_exit(app);
    drop(harness);
    let reopened = Database::new(&path).unwrap();
    let ids = reopened.pastes.list_canonical_ids_batch(5, None).unwrap();
    assert_eq!(ids.len(), 1);
    let saved = reopened.pastes.get(&ids[0]).unwrap().unwrap();
    assert_eq!(saved.content, "firstsecond");
}
