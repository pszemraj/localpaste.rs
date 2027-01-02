//! Paste-creation tests for selection and sidebar projection behavior.

use super::*;

#[test]
fn paste_created_clean_visible_focuses_editor_after_content_on_next_render() {
    let mut harness = make_app();

    let content = "café 🦀\nnew-content";
    let mut created = Paste::new(content.to_string(), "new-note".to_string());
    created.id = "new-id".to_string();

    finish_creation(&mut harness.app, &harness.cmd_rx, created, None);

    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
    assert!(
        harness.app.focus_editor_next,
        "clean visible paste creation should queue a virtual-editor focus request"
    );

    let ctx = egui::Context::default();
    configure_virtual_editor_test_ctx(&ctx);
    run_editor_panel_once(&mut harness.app, &ctx, egui::RawInput::default());

    let editor_id = egui::Id::new(VIRTUAL_EDITOR_ID);
    assert!(ctx.memory(|m| m.has_focus(editor_id)));
    assert!(
        !harness.app.focus_editor_next,
        "virtual editor should consume the one-frame focus request"
    );
    assert_eq!(
        harness.app.virtual_editor_state.cursor(),
        content.chars().count()
    );
    run_editor_panel_once(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            events: vec![egui::Event::Paste("next".into())],
            ..Default::default()
        },
    );
    assert_eq!(harness.app.active_snapshot(), format!("{content}next"));
}

/// A harness whose Rust language filter lists only `alpha`, and a created Python paste it hides.
fn rust_filtered_harness() -> (TestHarness, Paste) {
    let mut harness = make_app();
    assert!(harness.app.acquire_paste_lock("alpha"));
    harness.app.all_pastes = vec![test_summary("alpha", "Alpha", Some("rust"), 7)];
    harness.app.pastes = harness.app.all_pastes.clone().into();
    harness
        .app
        .set_active_language_filter(Some("rust".to_string()));

    let mut created = Paste::new("print('hi')".to_string(), "new-note".to_string());
    created.id = "new-id".to_string();
    created.language = Some("python".to_string());
    created.language_is_manual = true;
    (harness, created)
}

fn visible_ids(app: &LocalPasteApp) -> Vec<&str> {
    app.pastes.iter().map(|item| item.id.as_str()).collect()
}

/// Applies a background list refresh carrying the cached rows.
fn refresh_list(app: &mut LocalPasteApp) {
    let items = app.all_pastes.clone();
    app.apply_event(CoreEvent::PasteList { items });
}

fn status_text(app: &LocalPasteApp) -> Option<&str> {
    app.status.as_ref().map(|status| status.text.as_str())
}

#[test]
fn paste_created_hidden_by_active_filter_opens_and_survives_refreshes() {
    let (mut harness, created) = rust_filtered_harness();

    finish_creation(&mut harness.app, &harness.cmd_rx, created, None);

    assert!(
        harness
            .app
            .all_pastes
            .iter()
            .any(|item| item.id == "new-id"),
        "canonical cache should include the newly created paste"
    );
    assert_eq!(
        visible_ids(&harness.app),
        ["alpha"],
        "visible projection should continue honoring the active language filter"
    );
    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
    assert_eq!(harness.app.active_snapshot(), "print('hi')");
    assert!(
        harness.app.focus_editor_next,
        "typing goes to the new paste, not the one it replaced"
    );
    assert_eq!(
        status_text(&harness.app),
        Some("Created new paste; current filters hide it in the sidebar.")
    );
    assert!(harness.app.toasts.is_empty());
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));

    refresh_list(&mut harness.app);
    assert_eq!(visible_ids(&harness.app), ["alpha"]);
    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn paste_created_during_active_search_opens_and_survives_the_search_reply() {
    let mut harness = make_app();
    assert!(harness.app.acquire_paste_lock("alpha"));
    harness.app.search_query = "alpha".to_string();
    harness.app.search_last_sent = "alpha".to_string();
    harness.app.search_last_input_at = None;
    harness.app.pastes = vec![test_summary("alpha", "Alpha", None, 7)].into();
    harness.app.all_pastes = harness.app.pastes.clone();

    let mut created = Paste::new("new-content".to_string(), "Gamma".to_string());
    created.id = "new-id".to_string();

    finish_creation(&mut harness.app, &harness.cmd_rx, created, None);

    assert!(
        harness
            .app
            .all_pastes
            .iter()
            .any(|item| item.id == "new-id"),
        "canonical cache should include the newly created paste"
    );
    assert_eq!(
        visible_ids(&harness.app),
        ["alpha"],
        "active search results should remain the visible projection until refreshed"
    );
    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
    assert!(harness.app.focus_editor_next);
    assert!(
        harness.app.search_last_sent.is_empty(),
        "create should invalidate active-search cache"
    );
    assert!(
        harness.app.search_last_input_at.is_some(),
        "search dispatch timestamp should be rewound so refresh happens immediately"
    );
    assert_eq!(
        status_text(&harness.app),
        Some("Created new paste; refreshing search results.")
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

    // The refreshed results still leave the new paste out.
    harness.app.apply_event(CoreEvent::SearchResults {
        collection: SidebarCollection::All,
        scope: localpaste_core::models::paste::SearchScope::All,
        query: "alpha".to_string(),
        folder_id: None,
        language: None,
        items: vec![test_summary("alpha", "Alpha", None, 7)],
    });
    assert_eq!(visible_ids(&harness.app), ["alpha"]);
    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
}

#[test]
fn paste_created_hidden_while_dirty_opens_after_the_save_and_survives_refreshes() {
    let (mut harness, created) = rust_filtered_harness();
    set_active_content(&mut harness.app, "edited-old");
    harness.app.save_status = SaveStatus::Dirty;
    harness.app.last_edit_at = Some(Instant::now());

    harness.app.apply_event(CoreEvent::PasteCreated {
        request_id: None,
        paste: created,
    });

    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("new-id"));
    assert_eq!(harness.app.active_snapshot(), "edited-old");
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::UpdatePasteVirtual { id, .. } => assert_eq!(id, "alpha"),
        other => panic!("unexpected command: {:?}", other),
    }

    // A refresh before the save ack keeps the queued switch.
    refresh_list(&mut harness.app);
    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("new-id"));

    let mut saved = Paste::new("edited-old".to_string(), "Alpha".to_string());
    saved.id = "alpha".to_string();
    saved.language = Some("rust".to_string());
    saved.language_is_manual = true;
    harness
        .app
        .apply_event(CoreEvent::PasteSaved { paste: saved });

    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
    assert!(harness.app.pending_selection_id.is_none());
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::GetPaste { id, .. } => assert_eq!(id, "new-id"),
        other => panic!("unexpected command: {:?}", other),
    }

    refresh_list(&mut harness.app);
    assert_eq!(visible_ids(&harness.app), ["alpha"]);
    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
    assert!(matches!(
        harness.cmd_rx.try_recv(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn paste_created_hidden_during_version_overlay_opens_when_it_closes() {
    let (mut harness, created) = rust_filtered_harness();
    harness.app.version_ui.history_modal_open = true;

    harness.app.apply_event(CoreEvent::PasteCreated {
        request_id: None,
        paste: created,
    });
    assert_eq!(harness.app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(harness.app.pending_selection_id.as_deref(), Some("new-id"));

    harness.app.close_history_modal();
    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
    match recv_cmd(&harness.cmd_rx) {
        CoreCmd::GetPaste { id, .. } => assert_eq!(id, "new-id"),
        other => panic!("unexpected command: {:?}", other),
    }

    refresh_list(&mut harness.app);
    assert_eq!(harness.app.selected_id.as_deref(), Some("new-id"));
}

#[test]
fn repeated_plain_paste_follows_dirty_create_through_save_and_filtered_load() {
    for timing in ["same frame", "creating", "saving", "loading", "loaded"] {
        let (mut harness, _tx) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.all_pastes = vec![test_summary("alpha", "Alpha", Some("rust"), 7)];
        app.pastes = app.all_pastes.clone().into();
        app.set_active_language_filter(Some("rust".into()));
        set_active_content(app, "edited-old");
        app.mark_dirty();
        app.editor_find.open = true;
        app.editor_find.query = "foo".into();
        let suffix = egui::Event::Paste("!".into());
        let mut events = vec![egui::Event::Paste("foo bar".into())];
        if timing == "same frame" {
            events.push(suffix.clone());
        }
        run_discovery_frame_with_modifiers(app, &ctx, events, primary_command_modifiers());
        let CoreCmd::CreatePaste {
            content,
            request_id,
        } = recv_cmd(&harness.cmd_rx)
        else {
            panic!("expected a new paste");
        };
        assert_eq!(content, "foo bar");
        let send_suffix = |app: &mut LocalPasteApp, stage| {
            let events = if timing == stage {
                vec![suffix.clone()]
            } else {
                vec![]
            };
            run_discovery_frame_with_modifiers(app, &ctx, events, primary_command_modifiers());
        };
        send_suffix(app, "creating");
        assert!(harness.cmd_rx.is_empty());
        let mut created = Paste::new(content, "New".into());
        created.id = "new-id".into();
        app.apply_event(CoreEvent::PasteCreated {
            request_id: Some(request_id),
            paste: created.clone(),
        });
        assert!(
            matches!(recv_cmd(&harness.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == "alpha")
        );
        send_suffix(app, "saving");
        assert_eq!(app.active_snapshot(), "edited-old");
        let mut saved = app.selected_paste.clone().unwrap();
        saved.content = app.active_snapshot();
        saved.language = Some("rust".into());
        app.apply_event(CoreEvent::PasteSaved { paste: saved });
        let CoreCmd::GetPaste {
            id,
            selection_epoch,
        } = recv_cmd(&harness.cmd_rx)
        else {
            panic!("expected load")
        };
        assert_eq!(id, created.id);
        app.apply_event(CoreEvent::PasteLoaded {
            paste: created.clone(),
            selection_epoch: selection_epoch.wrapping_sub(1),
        });
        send_suffix(app, "loading");
        assert!(app.selected_paste.is_none());
        app.apply_event(CoreEvent::PasteLoaded {
            paste: created,
            selection_epoch,
        });
        send_suffix(app, "loaded");
        assert_eq!(app.active_snapshot(), "foo bar!", "{timing}");
        assert!(ctx.memory(|m| m.has_focus(egui::Id::new(VIRTUAL_EDITOR_ID))));
        assert_eq!(app.virtual_editor_state.cursor(), 8);
        assert_eq!(visible_ids(app), ["alpha"]);
        for (key, expected) in [(egui::Key::Z, "foo bar"), (egui::Key::Y, "foo bar!")] {
            run_discovery_frame_once(app, &ctx, vec![command_key_event(key)]);
            assert_eq!(app.active_snapshot(), expected);
        }
    }
}

#[test]
fn new_and_explicit_clipboard_create_keep_the_following_edits_in_order() {
    for explicit in [false, true] {
        let (mut harness, _tx) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.focus_editor_next = true;
        run_discovery_frame_once(app, &ctx, vec![]);
        let first = if explicit {
            app.request_paste_as_new(&ctx);
            egui::Event::Paste("foo bar".into())
        } else {
            command_key_event(egui::Key::N)
        };
        let events = vec![
            first,
            egui::Event::Text("!".into()),
            egui::Event::Paste("abc".into()),
        ];
        run_discovery_frame_once(app, &ctx, events);
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&harness.cmd_rx)
        else {
            panic!("expected create")
        };
        let initial = if explicit { "foo bar" } else { "" };
        assert_eq!(content, initial);
        run_discovery_frame_once(
            app,
            &ctx,
            vec![
                command_key_event(egui::Key::I),
                egui::Event::Text("?".into()),
            ],
        );
        assert!(app.properties_drawer_open);
        assert_eq!(app.active_snapshot(), "content");
        finish_creation(
            app,
            &harness.cmd_rx,
            Paste::new(content, "new".into()),
            Some(request_id),
        );
        for suffix in ["!abc", "!abc?"] {
            run_discovery_frame_once(app, &ctx, vec![]);
            assert_eq!(app.active_snapshot(), format!("{initial}{suffix}"));
        }
        assert!(app.pending_editor_open.is_none());
        assert!(harness.cmd_rx.is_empty());
    }
}

#[test]
fn delayed_creation_never_replays_clicks_at_moved_rows_or_delete() {
    for label in ["Charlie", "Delete"] {
        let (mut h, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut h.app;
        let now = Utc::now();
        let rows = ["Alpha", "Charlie", "Delta"]
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                test_summary_at(
                    &name.to_lowercase(),
                    name,
                    None,
                    7,
                    now - chrono::Duration::seconds(index as i64 + 1),
                )
            })
            .collect();
        app.apply_event(CoreEvent::PasteList { items: rows });
        let output = run_frames(3, || run_discovery_frame_once(app, &ctx, vec![]));
        let pos = label_rects(&output, label, |_| true)
            .pop()
            .unwrap()
            .center();
        app.create_new_paste();
        let CoreCmd::CreatePaste { request_id, .. } = recv_cmd(&h.cmd_rx) else {
            panic!("expected creation");
        };
        run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("my note".into())]);
        click_primary(pos, None, |events| {
            run_discovery_frame_once(app, &ctx, events)
        });
        let new = Paste::new(String::new(), "New".into());
        let id = new.id.clone();
        finish_creation(app, &h.cmd_rx, new, Some(request_id));
        run_frames(4, || run_discovery_frame_once(app, &ctx, vec![]));
        assert_eq!(app.selected_id.as_ref(), Some(&id));
        assert_eq!(app.active_snapshot(), "my note");
        assert!(app.pending_selection_id.is_none(), "{label}");
        assert!(app.pending_delete_id.is_none(), "{label}");
        assert!(h.cmd_rx.is_empty(), "{label}");
    }
}

#[test]
fn new_editor_replays_edits_before_a_click_or_search_shortcut() {
    for search in [true, false] {
        let (mut harness, _events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        let mut events = vec![
            command_key_event(egui::Key::N),
            egui::Event::Text("hello".into()),
        ];
        if search {
            events.extend([
                command_key_event(egui::Key::S),
                command_key_event(egui::Key::F),
                egui::Event::Text("query".into()),
            ]);
        } else {
            for pressed in [true, false] {
                events.push(egui::Event::PointerButton {
                    pos: egui::pos2(850.0, 400.0),
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            events.push(command_key_event(egui::Key::S));
        }
        run_discovery_frame_once(app, &ctx, events);
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&harness.cmd_rx)
        else {
            panic!("expected a new paste");
        };
        run_frames(2, || run_discovery_frame_once(app, &ctx, vec![]));
        let paste = Paste::new(content, "new".into());
        let created_id = paste.id.clone();
        finish_creation(app, &harness.cmd_rx, paste, Some(request_id));
        run_frames(3, || run_discovery_frame_once(app, &ctx, vec![]));
        assert_eq!(app.active_snapshot(), "hello");
        assert!(
            matches!(recv_cmd(&harness.cmd_rx), CoreCmd::UpdatePasteVirtual { id, .. } if id == created_id)
        );
        if search {
            assert_eq!(app.search_query, "query");
        }
    }
}

#[test]
fn canceled_failed_and_superseded_creates_never_redirect_input() {
    for outcome in ["escape", "failed", "early failure", "superseded"] {
        let (mut harness, _tx) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.focus_editor_next = true;
        run_discovery_frame_once(app, &ctx, vec![]);
        run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::A)]);
        assert_eq!(app.virtual_selected_text().as_deref(), Some("content"));
        run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::N)]);
        let CoreCmd::CreatePaste { request_id, .. } = recv_cmd(&harness.cmd_rx) else {
            unreachable!()
        };
        if outcome == "early failure" {
            app.apply_event(CoreEvent::PasteCreateFailed {
                request_id,
                content: String::new(),
                message: "Create failed".into(),
            });
            assert!(!app.has_queued_editor_input());
        }
        run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("obsolete".into())]);
        match outcome {
            "escape" => {
                run_discovery_frame_once(
                    app,
                    &ctx,
                    vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
                );
            }
            "failed" => app.apply_event(CoreEvent::PasteCreateFailed {
                request_id,
                content: "clipboard ".into(),
                message: "Create failed".into(),
            }),
            "early failure" => {
                run_discovery_frame_once(
                    app,
                    &ctx,
                    vec![key_event(egui::Key::Backspace, egui::Modifiers::NONE)],
                );
                run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("ed".into())]);
                assert_eq!(app.virtual_selected_text().as_deref(), Some("content"));
            }
            _ => {
                app.create_new_paste();
                run_discovery_frame_once(app, &ctx, vec![egui::Event::Paste("latest".into())]);
            }
        }
        app.apply_event(CoreEvent::PasteCreated {
            paste: Paste::new("late".into(), "stale".into()),
            request_id: Some(request_id),
        });
        assert_eq!(app.selected_id.as_deref(), Some("alpha"));
        assert_eq!(app.active_snapshot(), "content");
        if matches!(outcome, "failed" | "early failure") {
            assert!(app.repair_has_queued_input());
            run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::S)]);
            let CoreCmd::CreatePaste {
                request_id: retry,
                content,
            } = recv_cmd(&harness.cmd_rx)
            else {
                panic!("retry should request a new destination")
            };
            assert_ne!(request_id, retry);
            assert!(content.is_empty());
            finish_creation(
                app,
                &harness.cmd_rx,
                Paste::new(content, "new".into()),
                Some(retry),
            );
            run_frames(4, || run_discovery_frame_once(app, &ctx, vec![]));
            let expected = if outcome == "failed" {
                "clipboard obsolete"
            } else {
                "obsoleted"
            };
            assert_eq!(app.active_snapshot(), expected);
            assert!(
                matches!(recv_cmd(&harness.cmd_rx), CoreCmd::UpdatePasteVirtual { id, content } if Some(&id) == app.selected_id.as_ref() && content == expected)
            );
        }
        if outcome == "superseded" {
            let CoreCmd::CreatePaste {
                request_id: second, ..
            } = recv_cmd(&harness.cmd_rx)
            else {
                unreachable!()
            };
            assert_ne!(second, request_id);
            app.apply_event(CoreEvent::PasteCreateFailed {
                request_id,
                content: "stale".into(),
                message: "stale".into(),
            });
            finish_creation(
                app,
                &harness.cmd_rx,
                Paste::new(String::new(), "new".into()),
                Some(second),
            );
            run_discovery_frame_once(app, &ctx, vec![]);
            assert_eq!(app.active_snapshot(), "latest");
        }
        assert!(app.pending_editor_open.is_none());
    }
}

#[test]
fn save_follows_retained_input_through_an_outgoing_save_retry() {
    for (retry, error_precedes_save) in [(false, false), (true, false), (true, true)] {
        let (mut h, _events) = make_app_with_event_tx();
        let app = &mut h.app;
        let ctx = egui::Context::default();
        app.autosave_delay = Duration::from_secs(90);
        if retry {
            app.mark_dirty();
        }
        app.create_new_paste();
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&h.cmd_rx)
        else {
            unreachable!()
        };
        run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("new note".into())]);
        if !error_precedes_save {
            run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::S)]);
        }
        assert!(h.cmd_rx.is_empty());
        let paste = Paste::new(content, "New".into());
        app.apply_event(CoreEvent::PasteCreated {
            request_id: Some(request_id),
            paste: paste.clone(),
        });
        if retry {
            assert!(
                matches!(recv_cmd(&h.cmd_rx),CoreCmd::UpdatePasteVirtual{id,..} if id=="alpha")
            );
            app.apply_event(CoreEvent::Error {
                source: crate::backend::CoreErrorSource::SaveContent,
                message: "too big".into(),
            });
            if error_precedes_save {
                // The failure can land between the last letter and its Save chord.
                run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::S)]);
                assert!(
                    matches!(recv_cmd(&h.cmd_rx), CoreCmd::UpdatePasteVirtual {id, ..} if id == "alpha")
                );
                app.apply_event(CoreEvent::Error {
                    source: crate::backend::CoreErrorSource::SaveContent,
                    message: "still too big".into(),
                });
            }
            app.focus_editor_next = true;
            run_discovery_frame_once(
                app,
                &ctx,
                vec![
                    command_key_event(egui::Key::A),
                    egui::Event::Text("ok".into()),
                    command_key_event(egui::Key::S),
                ],
            );
            assert_eq!(app.active_snapshot(), "ok");
            assert!(
                matches!(recv_cmd(&h.cmd_rx),CoreCmd::UpdatePasteVirtual{id,..} if id=="alpha")
            );
            let mut saved = app.selected_paste.clone().unwrap();
            saved.content = "ok".into();
            app.apply_event(CoreEvent::PasteSaved { paste: saved });
        }
        let CoreCmd::GetPaste {
            id,
            selection_epoch,
        } = recv_cmd(&h.cmd_rx)
        else {
            unreachable!()
        };
        assert_eq!(id, paste.id);
        app.apply_event(CoreEvent::PasteLoaded {
            paste,
            selection_epoch,
        });
        run_discovery_frame_once(app, &ctx, vec![]);
        assert_eq!(app.active_snapshot(), "new note");
        run_discovery_frame_once(app, &ctx, vec![]);
        assert!(
            matches!(recv_cmd(&h.cmd_rx),CoreCmd::UpdatePasteVirtual{id:target,content,..} if target==id && content=="new note")
        );
        assert!(h.cmd_rx.is_empty());
    }
}

#[test]
fn earlier_list_or_delete_reply_does_not_cancel_new_editor_input() {
    for delete in [false, true] {
        let (mut h, _events) = make_app_with_event_tx();
        let app = &mut h.app;
        let ctx = egui::Context::default();
        assert!(app.acquire_paste_lock("alpha"));
        if delete {
            app.all_pastes.push(test_summary("beta", "Beta", None, 4));
            app.recompute_visible_pastes();
        } else {
            app.clear_selection();
        }
        app.create_new_paste();
        let CoreCmd::CreatePaste {
            request_id,
            content,
        } = recv_cmd(&h.cmd_rx)
        else {
            unreachable!()
        };
        run_discovery_frame_once(app, &ctx, vec![egui::Event::Text("first note".into())]);
        if delete {
            app.apply_event(CoreEvent::PasteDeleted {
                id: "alpha".into(),
                undo_token: None,
            });
            assert!(matches!(recv_cmd(&h.cmd_rx), CoreCmd::ListPastes { .. }));
        } else {
            app.apply_event(CoreEvent::PasteList { items: vec![] });
        }
        finish_creation(
            app,
            &h.cmd_rx,
            Paste::new(content, "New".into()),
            Some(request_id),
        );
        run_discovery_frame_once(app, &ctx, vec![]);
        assert_eq!(app.active_snapshot(), "first note");
    }
}

#[test]
fn closing_history_saves_metadata_before_opening_duplicate() {
    let (mut h, created) = rust_filtered_harness();
    let app = &mut h.app;
    app.edit_name = "renamed".into();
    app.refresh_metadata_dirty();
    app.version_ui.history_modal_open = true;
    app.apply_event(CoreEvent::PasteCreated {
        request_id: None,
        paste: created,
    });
    app.close_history_modal();
    assert!(matches!(
        recv_cmd(&h.cmd_rx),
        CoreCmd::UpdatePasteMeta { .. }
    ));
    let mut paste = app.selected_paste.clone().unwrap();
    paste.name = app.edit_name.clone();
    app.apply_event(CoreEvent::PasteMetaSaved { paste });
    assert!(matches!(recv_cmd(&h.cmd_rx),CoreCmd::GetPaste{id,..} if id=="new-id"));
}
