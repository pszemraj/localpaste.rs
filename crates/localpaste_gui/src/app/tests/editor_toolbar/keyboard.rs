//! Keyboard ownership around metadata fields and open popups.

use super::*;
use crate::app::virtual_editor::PlatformFlavor;

/// Focuses a field by pointer, optionally typing in the same batch as the press.
fn click_field(app: &mut LocalPasteApp, ctx: &egui::Context, id: &str, typed: Option<&str>) {
    let _ = render_at(app, ctx, LANGUAGE_COMBO_FRAME_WIDTH);
    let center = ctx
        .read_response(egui::Id::new(id))
        .unwrap_or_else(|| panic!("{id} is rendered"))
        .rect
        .center();
    click_toolbar(
        app,
        ctx,
        LANGUAGE_COMBO_FRAME_WIDTH,
        center,
        typed.map(|text| egui::Event::Text(text.to_string())),
    );
    assert!(field_focused(ctx, id), "{id} has focus after a click");
}

fn field_focused(ctx: &egui::Context, id: &str) -> bool {
    ctx.memory(|memory| memory.has_focus(egui::Id::new(id)))
}

/// Metadata names sent since the last drain.
fn saved_names(cmd_rx: &Receiver<CoreCmd>) -> Vec<Option<String>> {
    cmd_rx
        .try_iter()
        .filter_map(|cmd| match cmd {
            CoreCmd::UpdatePasteMeta { name, .. } => Some(name),
            _ => None,
        })
        .collect()
}

#[test]
fn properties_waits_for_the_selected_paste_before_accepting_edits() {
    let (mut harness, _events) = make_app_with_event_tx();
    let ctx = egui::Context::default();
    let app = &mut harness.app;
    app.properties_drawer_open = true;
    app.all_pastes.push(test_summary("beta", "Beta", None, 4));
    app.pastes = app.all_pastes.clone().into();
    let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
    let name = ctx
        .read_response(egui::Id::new(PROPERTIES_NAME_INPUT_ID))
        .unwrap()
        .rect
        .center();
    assert!(app.select_paste("beta".into()));
    let CoreCmd::GetPaste {
        id,
        selection_epoch,
    } = recv_cmd(&harness.cmd_rx)
    else {
        panic!("expected selection load");
    };
    assert_eq!(id, "beta");
    assert!(app.selected_paste.is_none());
    click_toolbar(
        app,
        &ctx,
        LANGUAGE_COMBO_FRAME_WIDTH,
        name,
        Some(egui::Event::Text("Z".into())),
    );
    assert!(app.edit_name.is_empty());
    assert!(!app.metadata_dirty);
    run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::S)]);
    assert!(!metadata_save_dispatched(&harness.cmd_rx));

    let mut paste =
        Paste::new_with_language("body".into(), "Beta".into(), Some("rust".into()), true);
    paste.id = id;
    paste.tags = vec!["keep".into()];
    app.apply_event(CoreEvent::PasteLoaded {
        paste,
        selection_epoch,
    });
    click_field(app, &ctx, PROPERTIES_NAME_INPUT_ID, Some("Z"));
    run_discovery_frame_once(app, &ctx, vec![command_key_event(egui::Key::S)]);
    assert!(harness.cmd_rx.try_iter().any(|cmd| matches!(cmd,
        CoreCmd::UpdatePasteMeta { id, name, tags: None, language: None, language_is_manual: None, .. }
            if id == "beta" && name.as_deref() == Some("BetaZ")
    )));
}

#[test]
fn autosave_keeps_the_focused_tag_text_and_caret_between_keystrokes() {
    for (prefix, suffix, expected) in [
        ("rust, ", "python", vec!["rust", "python"]),
        (r#""New York, "#, r#"NY""#, vec!["New York, NY"]),
    ] {
        let (mut harness, events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.properties_drawer_open = true;
        click_field(app, &ctx, PROPERTIES_TAGS_INPUT_ID, None);
        let _ = type_keys(app, &ctx, prefix, KEYSTROKE_GAP);
        assert_eq!(app.edit_tags, prefix);

        // Let the idle timer expire while the caret is still in the Tags field.
        app.metadata_edit_at = Some(Instant::now() - app.autosave_delay);
        let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
        let CoreCmd::UpdatePasteMeta {
            tags: Some(tags), ..
        } = recv_cmd(&harness.cmd_rx)
        else {
            panic!("expected tag autosave");
        };
        let mut paste = app.selected_paste.clone().unwrap();
        paste.tags = tags;
        events.send(CoreEvent::PasteMetaSaved { paste }).unwrap();
        let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
        assert!(field_focused(&ctx, PROPERTIES_TAGS_INPUT_ID));
        assert_eq!(app.edit_tags, prefix);
        assert!(!app.metadata_dirty);
        assert!(app.edited_tags().is_none());

        let _ = type_keys(app, &ctx, suffix, KEYSTROKE_GAP);
        assert_eq!(app.edit_tags, format!("{prefix}{suffix}"));
        assert!(app.metadata_dirty);
        app.metadata_edit_at = Some(Instant::now() - app.autosave_delay);
        let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
        assert!(matches!(recv_cmd(&harness.cmd_rx),
            CoreCmd::UpdatePasteMeta { tags: Some(tags), .. } if tags == expected
        ));
    }
}

#[test]
fn escape_in_the_title_restores_its_name_and_saves_nothing() {
    let mut harness = make_app();
    let ctx = egui::Context::default();
    click_field(&mut harness.app, &ctx, TITLE_INPUT_ID, None);
    let _ = type_keys(&mut harness.app, &ctx, "Z", KEYSTROKE_GAP);
    assert_eq!(harness.app.edit_name, "AlphaZ");
    assert!(harness.app.metadata_dirty);
    let _ = saved_names(&harness.cmd_rx);

    let output = press_key(&mut harness.app, &ctx, egui::Key::Escape);
    assert_eq!(harness.app.edit_name, "Alpha");
    assert!(!harness.app.metadata_dirty, "nothing is left to save");
    assert!(editor_text_rect(&output, "Alpha").is_some());
    assert!(
        !field_focused(&ctx, TITLE_INPUT_ID),
        "Escape releases focus"
    );
    assert!(
        saved_names(&harness.cmd_rx).is_empty(),
        "Escape saves nothing"
    );

    // Save establishes a fresh cancel point even before its reply comes back.
    click_field(&mut harness.app, &ctx, TITLE_INPUT_ID, Some("Z"));
    let saved = harness.app.edit_name.clone();
    run_discovery_frame_once(
        &mut harness.app,
        &ctx,
        vec![command_key_event(egui::Key::S)],
    );
    assert_eq!(saved_names(&harness.cmd_rx), [Some(saved.clone())]);
    let _ = press_key(&mut harness.app, &ctx, egui::Key::Escape);
    assert_eq!(harness.app.edit_name, saved);
    let mut paste = harness.app.selected_paste.clone().unwrap();
    paste.name = saved;
    harness.app.apply_event(CoreEvent::PasteMetaSaved { paste });
    assert!(!harness.app.metadata_dirty);

    // A second Save replaces the Escape baseline even before the first reply.
    click_field(&mut harness.app, &ctx, TITLE_INPUT_ID, Some("A"));
    let first = harness.app.edit_name.clone();
    run_discovery_frame_once(
        &mut harness.app,
        &ctx,
        vec![command_key_event(egui::Key::S)],
    );
    assert_eq!(saved_names(&harness.cmd_rx), [Some(first.clone())]);
    let _ = type_keys(&mut harness.app, &ctx, "B", KEYSTROKE_GAP);
    let second = harness.app.edit_name.clone();
    assert_ne!(first, second);
    run_discovery_frame_once(
        &mut harness.app,
        &ctx,
        vec![command_key_event(egui::Key::S)],
    );
    assert!(saved_names(&harness.cmd_rx).is_empty());
    let _ = type_keys(&mut harness.app, &ctx, "C", KEYSTROKE_GAP);
    let _ = press_key(&mut harness.app, &ctx, egui::Key::Escape);
    assert_eq!(harness.app.edit_name, second);
    let mut paste = harness.app.selected_paste.clone().unwrap();
    paste.name = first;
    harness.app.apply_event(CoreEvent::PasteMetaSaved {
        paste: paste.clone(),
    });
    assert_eq!(saved_names(&harness.cmd_rx), [Some(second.clone())]);
    paste.name = second.clone();
    harness.app.apply_event(CoreEvent::PasteMetaSaved { paste });
    assert_eq!(harness.app.edit_name, second);
    assert!(!harness.app.metadata_dirty);

    // Escape arriving in the same native batch belongs after Save.
    click_field(&mut harness.app, &ctx, TITLE_INPUT_ID, Some("X"));
    let name = harness.app.edit_name.clone();
    run_discovery_frame_once(
        &mut harness.app,
        &ctx,
        vec![
            command_key_event(egui::Key::S),
            key_event(egui::Key::Escape, egui::Modifiers::NONE),
        ],
    );
    run_discovery_frame_once(&mut harness.app, &ctx, vec![]);
    assert_eq!(harness.app.edit_name, name);
    assert_eq!(saved_names(&harness.cmd_rx), [Some(name)]);

    // Enter still commits a rename.
    let mut harness = make_app();
    let ctx = egui::Context::default();
    click_field(&mut harness.app, &ctx, TITLE_INPUT_ID, None);
    let _ = type_keys(&mut harness.app, &ctx, "Z", KEYSTROKE_GAP);
    let _ = press_key(&mut harness.app, &ctx, egui::Key::Enter);
    assert_eq!(
        saved_names(&harness.cmd_rx),
        [Some("AlphaZ".to_string())],
        "Enter saves the rename once"
    );
}

#[test]
fn clicking_away_from_the_title_still_commits_the_rename() {
    let mut harness = make_app();
    let ctx = egui::Context::default();
    click_field(&mut harness.app, &ctx, TITLE_INPUT_ID, None);
    let _ = type_keys(&mut harness.app, &ctx, "Z", KEYSTROKE_GAP);
    let _ = saved_names(&harness.cmd_rx);

    // Empty toolbar space between the metadata and the actions.
    let output = render_at(&mut harness.app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
    let apply = editor_text_rect(&output, "Apply").expect("Apply");
    let copy = editor_text_rect(&output, "Copy").expect("Copy");
    let away = egui::pos2((apply.right() + copy.left()) / 2.0, apply.center().y);
    let _ = click_toolbar(
        &mut harness.app,
        &ctx,
        LANGUAGE_COMBO_FRAME_WIDTH,
        away,
        None,
    );
    assert!(!field_focused(&ctx, TITLE_INPUT_ID));
    assert_eq!(saved_names(&harness.cmd_rx), [Some("AlphaZ".to_string())]);
}

#[test]
fn blank_title_can_be_canceled_after_autosave_without_blocking_other_fields() {
    for field in [TITLE_INPUT_ID, PROPERTIES_NAME_INPUT_ID] {
        let (mut harness, _) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.properties_drawer_open = true;
        let original_title = app.edit_name.clone();
        click_field(app, &ctx, field, None);
        run_full_update(
            app,
            &ctx,
            vec![
                command_key_event(egui::Key::A),
                egui::Event::Text("  ".into()),
            ],
        );
        assert!(app.edit_name.trim().is_empty(), "{field}");
        app.metadata_edit_at = Instant::now().checked_sub(app.autosave_delay);
        app.maybe_autosave_metadata(&ctx);
        assert!(saved_names(&harness.cmd_rx).is_empty(), "{field}");
        let _ = press_key(app, &ctx, egui::Key::Escape);
        assert_eq!(app.edit_name, original_title, "{field}");

        app.edit_name = " ".into();
        app.edit_tags = "retained".into();
        app.refresh_metadata_dirty();
        app.save_metadata_now();
        assert!(matches!(
            recv_cmd(&harness.cmd_rx),
            CoreCmd::UpdatePasteMeta { name: None, tags: Some(tags), .. } if tags == ["retained"]
        ));
    }
}

#[test]
fn in_flight_metadata_revert_is_saved_after_the_ack() {
    for (field, loaded, edited) in [
        (TITLE_INPUT_ID, "Alpha", "Beta"),
        (PROPERTIES_TAGS_INPUT_ID, "original", "updated"),
    ] {
        let (mut harness, _events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.properties_drawer_open = true;
        let mut paste = app.selected_paste.clone().unwrap();
        paste.tags = vec!["original".into()];
        app.select_loaded_paste(paste.clone());
        if field == TITLE_INPUT_ID {
            app.edit_name = edited.into();
            paste.name = edited.into();
        } else {
            app.edit_tags = edited.into();
            paste.tags = vec![edited.into()];
        }
        app.refresh_metadata_dirty();
        app.save_metadata_now();
        assert!(matches!(
            recv_cmd(&harness.cmd_rx),
            CoreCmd::UpdatePasteMeta { .. }
        ));
        click_field(app, &ctx, field, None);
        run_full_update(
            app,
            &ctx,
            vec![
                command_key_event(egui::Key::A),
                egui::Event::Text(loaded.into()),
            ],
        );
        assert!(app.metadata_save_in_flight, "{field}");
        if field == TITLE_INPUT_ID {
            assert!(!app.metadata_dirty, "{field} matches the loaded row");
        }
        assert!(
            app.metadata_request_changed(),
            "{field} supersedes the write"
        );
        let last_edit = app.metadata_edit_at.expect("revert arms autosave");
        app.apply_event(CoreEvent::PasteMetaSaved { paste });
        assert_eq!(app.metadata_edit_at, Some(last_edit));
        assert!(app.metadata_dirty);
        app.metadata_edit_at = Instant::now().checked_sub(app.autosave_delay);
        app.maybe_autosave_metadata(&ctx);
        if field == TITLE_INPUT_ID {
            assert!(saved_names(&harness.cmd_rx).is_empty());
            // A revert typed while a write is in flight still needs acceptance.
            let _ = press_key(app, &ctx, egui::Key::Enter);
        }
        assert!(matches!(
            recv_cmd(&harness.cmd_rx),
            CoreCmd::UpdatePasteMeta { name, tags, .. }
                if if field == TITLE_INPUT_ID { name.as_deref() == Some(loaded) }
                else { tags == Some(vec![loaded.into()]) }
        ));
    }
}

#[test]
fn save_ack_preserves_blank_title_until_cancel_or_blur() {
    for (field, metadata) in [(TITLE_INPUT_ID, false), (PROPERTIES_NAME_INPUT_ID, true)] {
        let (mut harness, _events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.properties_drawer_open = true;
        let mut paste = app.selected_paste.clone().unwrap();
        click_field(app, &ctx, field, None);
        run_full_update(
            app,
            &ctx,
            vec![
                command_key_event(egui::Key::A),
                egui::Event::Text(" ".into()),
            ],
        );
        assert_eq!(app.edit_name, " ");
        if metadata {
            app.edit_tags = "retained".into();
            paste.tags = vec!["retained".into()];
            app.refresh_metadata_dirty();
            app.save_metadata_now();
            assert!(matches!(
                recv_cmd(&harness.cmd_rx),
                CoreCmd::UpdatePasteMeta { name: None, .. }
            ));
            app.apply_event(CoreEvent::PasteMetaSaved { paste });
        } else {
            paste.content = "new body".into();
            set_active_content(app, &paste.content);
            app.mark_dirty();
            app.save_now();
            assert!(matches!(
                recv_cmd(&harness.cmd_rx),
                CoreCmd::UpdatePasteVirtual { .. }
            ));
            app.apply_event(CoreEvent::PasteSaved { paste });
        }
        assert_eq!(app.edit_name, " ");
        assert!(field_focused(&ctx, field));
        if metadata {
            click_field(app, &ctx, PROPERTIES_TAGS_INPUT_ID, None);
        } else {
            let _ = press_key(app, &ctx, egui::Key::Escape);
        }
        assert_eq!(app.edit_name, "Alpha");
    }
}

#[test]
fn escape_in_the_title_keeps_earlier_metadata_edits_staged() {
    // A rename staged before the title gained focus, and a language edit.
    for (name_before, language) in [("Alpha draft", None), ("Alpha", Some("python"))] {
        let mut harness = make_app();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.edit_name = name_before.to_string();
        if let Some(language) = language {
            app.edit_language = Some(language.to_string());
            app.edit_language_is_manual = true;
        }
        app.metadata_dirty = true;
        click_field(app, &ctx, TITLE_INPUT_ID, None);
        let _ = type_keys(app, &ctx, "Z", KEYSTROKE_GAP);
        let _ = saved_names(&harness.cmd_rx);

        let app = &mut harness.app;
        let _ = press_key(app, &ctx, egui::Key::Escape);
        assert_eq!(
            app.edit_name, name_before,
            "the name from focus time returns"
        );
        assert_eq!(app.edit_language.as_deref(), language);
        assert!(app.metadata_dirty, "the earlier edit still needs saving");
        assert!(
            saved_names(&harness.cmd_rx).is_empty(),
            "Escape saves nothing"
        );
    }
}

#[test]
fn escape_in_title_name_and_tags_restores_them() {
    for (id, typed, same_batch) in [
        (TITLE_INPUT_ID, "Z", false),
        (PROPERTIES_NAME_INPUT_ID, "Z", false),
        (PROPERTIES_TAGS_INPUT_ID, "x", false),
        // Typing that arrives with the focusing click is part of the edit Escape cancels.
        (TITLE_INPUT_ID, "Z", true),
        (PROPERTIES_NAME_INPUT_ID, "Z", true),
        (PROPERTIES_TAGS_INPUT_ID, "x", true),
    ] {
        let mut harness = make_app();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.properties_drawer_open = true;
        if same_batch {
            click_field(app, &ctx, id, Some(typed));
        } else {
            click_field(app, &ctx, id, None);
            let _ = type_keys(app, &ctx, typed, KEYSTROKE_GAP);
        }
        assert!(app.metadata_dirty, "{id}");
        assert!(
            app.edit_name == "AlphaZ" || app.edit_tags == "x",
            "{id} took the typing"
        );
        if id != PROPERTIES_TAGS_INPUT_ID {
            app.autosave_delay = Duration::ZERO;
            let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
            assert_eq!(
                app.service_autosave(&ctx),
                None,
                "no wake for a focused name"
            );
            assert!(
                !metadata_save_dispatched(&harness.cmd_rx),
                "{id} stays provisional"
            );

            // A logic-only frame sees the focused name as provisional too,
            // while the deadline for an unrelated body edit still works.
            insert_active_text(app, "new ", 0);
            app.mark_dirty();
            let mut hidden = egui::RawInput::default();
            hidden
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .minimized = Some(true);
            let _ = ctx.run_logic(&hidden, |ctx| app.poll_background_work(ctx));
            assert!(matches!(
                recv_cmd(&harness.cmd_rx),
                CoreCmd::UpdatePasteVirtual { .. }
            ));
            assert!(!metadata_save_dispatched(&harness.cmd_rx));
        }

        let _ = press_key(app, &ctx, egui::Key::Escape);
        assert_eq!(app.edit_name, "Alpha", "{id}");
        assert_eq!(app.edit_tags, "", "{id}");
        assert!(!app.metadata_dirty, "{id} leaves nothing to save");
        assert!(!field_focused(&ctx, id), "{id} releases focus");
        assert!(app.properties_drawer_open, "Escape leaves the drawer open");
        assert!(
            !metadata_save_dispatched(&harness.cmd_rx),
            "{id} saves nothing"
        );
    }
}

#[test]
fn escape_in_the_title_after_a_content_ack_leaves_nothing_to_save() {
    let mut harness = make_app();
    let ctx = egui::Context::default();
    load_language(&mut harness.app, None, false);
    click_field(&mut harness.app, &ctx, TITLE_INPUT_ID, None);
    let _ = type_keys(&mut harness.app, &ctx, "Z", KEYSTROKE_GAP);
    let _ = saved_names(&harness.cmd_rx);

    // A content save resolves the language while the title is being edited.
    let mut saved = harness.app.selected_paste.clone().expect("selected paste");
    saved.language = Some("python".to_string());
    saved.language_is_manual = true;
    harness
        .app
        .apply_event(CoreEvent::PasteSaved { paste: saved });
    assert_eq!(harness.app.edit_name, "AlphaZ", "the typed title stays");

    let output = press_key(&mut harness.app, &ctx, egui::Key::Escape);
    assert_eq!(harness.app.edit_name, "Alpha");
    assert!(!harness.app.metadata_dirty, "nothing is left to save");
    assert!(editor_text_rect(&output, "Python").is_some());
    assert!(
        saved_names(&harness.cmd_rx).is_empty(),
        "Escape saves nothing"
    );
}

/// The popups the arrow and delete routing tests open over the editor.
#[derive(Clone, Copy, Debug)]
enum OpenPopup {
    ToolbarLanguage,
    DrawerLanguage,
    MoreMenu,
}

/// Opens `popup` without changing any metadata.
fn open_popup(app: &mut LocalPasteApp, ctx: &egui::Context, popup: OpenPopup) {
    match popup {
        OpenPopup::ToolbarLanguage => {
            let _ = open_language_combo(app, ctx, LanguageCombo::Toolbar, "Auto");
        }
        OpenPopup::DrawerLanguage => {
            let _ = open_language_combo(app, ctx, LanguageCombo::Drawer, "Auto");
        }
        OpenPopup::MoreMenu => {
            let output = render_at(app, ctx, LANGUAGE_COMBO_FRAME_WIDTH);
            let more = editor_text_rect(&output, MORE_MENU_LABEL)
                .expect("More button")
                .center();
            let _ = click_toolbar(app, ctx, LANGUAGE_COMBO_FRAME_WIDTH, more, None);
        }
    }
    assert!(egui::Popup::is_any_open(ctx), "{popup:?} is open");
}

#[test]
fn arrow_keys_leave_the_selection_alone_while_a_popup_is_open() {
    for popup in [
        OpenPopup::ToolbarLanguage,
        OpenPopup::DrawerLanguage,
        OpenPopup::MoreMenu,
    ] {
        let mut harness = make_app();
        harness
            .app
            .all_pastes
            .push(test_summary("beta", "Beta", None, 4));
        harness.app.pastes = harness.app.all_pastes.clone().into();
        let ctx = egui::Context::default();
        let (key, neighbor) = match harness.app.sidebar_arrow_target_id(1) {
            Some(id) => (egui::Key::ArrowDown, id),
            None => (
                egui::Key::ArrowUp,
                harness.app.sidebar_arrow_target_id(-1).expect("neighbor"),
            ),
        };
        open_popup(&mut harness.app, &ctx, popup);
        if !matches!(popup, OpenPopup::MoreMenu) {
            // A switch would save the type-ahead choice before leaving the paste.
            let _ = type_keys(&mut harness.app, &ctx, "py", TYPEAHEAD_PAUSE);
            assert!(harness.app.metadata_dirty);
        }
        let _ = metadata_save_dispatched(&harness.cmd_rx);

        for arrow in [egui::Key::ArrowDown, egui::Key::ArrowUp] {
            let _ = press_key(&mut harness.app, &ctx, arrow);
            assert_eq!(
                harness.app.selected_id.as_deref(),
                Some("alpha"),
                "{arrow:?} under {popup:?}"
            );
            assert!(egui::Popup::is_any_open(&ctx), "{arrow:?} under {popup:?}");
        }
        assert!(
            !metadata_save_dispatched(&harness.cmd_rx),
            "no switch saved the type-ahead choice under {popup:?}"
        );

        // Once the popup closes, arrows move the sidebar selection again.
        let _ = press_key(&mut harness.app, &ctx, egui::Key::Escape);
        assert!(!egui::Popup::is_any_open(&ctx), "{popup:?}");
        assert!(!harness.app.metadata_dirty, "{popup:?}");
        let _ = press_key(&mut harness.app, &ctx, key);
        assert_eq!(
            harness.app.selected_id.as_deref(),
            Some(neighbor.as_str()),
            "after {popup:?}"
        );
    }
}

#[test]
fn delete_selected_chord_waits_while_a_popup_is_open() {
    let mac_command = egui::Modifiers {
        command: true,
        mac_cmd: true,
        ..Default::default()
    };
    with_platform(PlatformFlavor::Mac, || {
        for popup in [OpenPopup::ToolbarLanguage, OpenPopup::MoreMenu] {
            for key in [egui::Key::Backspace, egui::Key::Delete] {
                let (mut harness, _events) = make_app_with_event_tx();
                let ctx = egui::Context::default();
                open_popup(&mut harness.app, &ctx, popup);
                let delete_sent = |cmd_rx: &Receiver<CoreCmd>| {
                    cmd_rx
                        .try_iter()
                        .any(|cmd| matches!(cmd, CoreCmd::DeletePaste { id } if id == "alpha"))
                };
                let _ = delete_sent(&harness.cmd_rx);

                let chord = egui::RawInput {
                    events: std::iter::once(egui::Event::ModifiersChanged(mac_command))
                        .chain(vec![key_event(key, mac_command)])
                        .collect(),

                    ..input_at(LANGUAGE_COMBO_FRAME_WIDTH)
                };
                let _ = run_full_update_with_input(&mut harness.app, &ctx, chord.clone());
                let mut release = key_event(key, mac_command);
                if let egui::Event::Key { pressed, .. } = &mut release {
                    *pressed = false;
                }
                run_discovery_frame_once(&mut harness.app, &ctx, vec![release]);
                assert!(!delete_sent(&harness.cmd_rx), "Cmd+{key:?} under {popup:?}");

                assert!(harness.app.confirmation.is_none());
                // Once the popup closes, the chord can request confirmation again.
                let _ = press_key(&mut harness.app, &ctx, egui::Key::Escape);
                let _ = run_full_update_with_input(&mut harness.app, &ctx, chord);
                assert!(
                    harness.app.confirmation.is_some() && !delete_sent(&harness.cmd_rx),
                    "Cmd+{key:?} after {popup:?} closes"
                );
            }
        }
    });
}

/// A keyboard shortcut that opens a surface with its own text field.
#[derive(Clone, Copy, Debug)]
enum Surface {
    Palette,
    Picker,
    Help,
    SidebarSearch,
}

impl Surface {
    /// The surface's opening key and modifiers.
    fn chord(self) -> (egui::Key, egui::Modifiers) {
        let command = primary_command_modifiers();
        match self {
            Self::Palette => (egui::Key::K, command),
            Self::Picker => (
                egui::Key::K,
                egui::Modifiers {
                    shift: true,
                    ..command
                },
            ),
            Self::Help => (egui::Key::F1, egui::Modifiers::NONE),
            Self::SidebarSearch => (egui::Key::F, command),
        }
    }

    /// The text the surface's field holds.
    fn query(self, app: &LocalPasteApp) -> &str {
        match self {
            Self::Palette => &app.command_palette_query,
            Self::Picker => &app.paste_picker_query,
            Self::Help => &app.shortcut_help_query,
            Self::SidebarSearch => &app.search_query,
        }
    }
}

#[test]
fn a_surface_opened_over_a_language_popup_takes_the_typing() {
    for surface in [
        Surface::Palette,
        Surface::Picker,
        Surface::Help,
        Surface::SidebarSearch,
    ] {
        for combo in [LanguageCombo::Toolbar, LanguageCombo::Drawer] {
            let mut harness = make_app();
            let app = &mut harness.app;
            let ctx = egui::Context::default();
            let _ = open_language_combo(app, &ctx, combo, "Auto");

            let (key, modifiers) = surface.chord();
            let _ = run_full_update_with_input(
                app,
                &ctx,
                egui::RawInput {
                    events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
                        .chain(vec![key_event(key, modifiers)])
                        .collect(),

                    ..input_at(LANGUAGE_COMBO_FRAME_WIDTH)
                },
            );
            let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
            assert!(
                !egui::Popup::is_any_open(&ctx),
                "{surface:?} closes the {combo:?} popup"
            );

            let _ = type_keys(app, &ctx, "py", TYPEAHEAD_PAUSE);
            assert_eq!(surface.query(app), "py", "{surface:?} over {combo:?}");
            assert_eq!(
                app.edit_language, None,
                "{surface:?} typing reached the {combo:?} language"
            );
            assert!(!app.edit_language_is_manual, "{surface:?} over {combo:?}");
            assert!(!app.metadata_dirty, "{surface:?} over {combo:?}");
        }
    }
}

#[test]
fn a_keyboard_opened_language_popup_keeps_its_type_ahead() {
    let mut harness = make_app();
    let app = &mut harness.app;
    let ctx = egui::Context::default();
    click_field(app, &ctx, TITLE_INPUT_ID, None);
    let _ = press_key(app, &ctx, egui::Key::Tab);
    let combo = ctx
        .memory(|memory| memory.focused())
        .expect("Tab focuses the language combo");
    let _ = press_key(app, &ctx, egui::Key::Space);
    assert!(
        egui::ComboBox::is_open(&ctx, combo),
        "Space opens the popup"
    );

    // The focused combo button leaves typing to its popup.
    let _ = type_keys(app, &ctx, "py", TYPEAHEAD_PAUSE);
    assert!(egui::ComboBox::is_open(&ctx, combo));
    assert_eq!(app.edit_language.as_deref(), Some("python"));
    assert_eq!(app.edit_name, "Alpha");
}

#[test]
fn metadata_press_and_keys_apply_at_the_clicked_caret() {
    let (mut harness, _events) = make_app_with_event_tx();
    let app = &mut harness.app;
    let ctx = egui::Context::default();
    app.properties_drawer_open = true;
    click_field(app, &ctx, PROPERTIES_TAGS_INPUT_ID, Some("abc"));
    assert_eq!(app.edit_tags, "abc");
    let _ = type_keys(app, &ctx, "d", KEYSTROKE_GAP);
    assert_eq!(app.edit_tags, "abcd");

    click_field(app, &ctx, TITLE_INPUT_ID, None);
    let frame_with = |app: &mut LocalPasteApp, events| {
        run_full_update_with_input(
            app,
            &ctx,
            egui::RawInput {
                events,
                ..input_at(LANGUAGE_COMBO_FRAME_WIDTH)
            },
        )
    };
    let output = frame_with(
        app,
        vec![key_event(egui::Key::ArrowLeft, egui::Modifiers::NONE); 3],
    );
    let pos = output
        .platform_output
        .ime
        .expect("title caret")
        .cursor_rect
        .center();
    let _ = frame_with(
        app,
        vec![key_event(egui::Key::ArrowRight, egui::Modifiers::NONE); 3],
    );
    click_toolbar(
        app,
        &ctx,
        LANGUAGE_COMBO_FRAME_WIDTH,
        pos,
        Some(key_event(egui::Key::Backspace, egui::Modifiers::NONE)),
    );
    assert_eq!(app.edit_name, "Apha");

    // Keep this press outside the preceding click's multi-click interval.
    let _ = run_full_update_with_input(
        app,
        &ctx,
        egui::RawInput {
            time: Some(ctx.input(|input| input.time) + 1.0),
            events: vec![key_event(egui::Key::ArrowLeft, egui::Modifiers::NONE); 5],
            ..input_at(LANGUAGE_COMBO_FRAME_WIDTH)
        },
    );
    let output = frame_with(
        app,
        vec![key_event(egui::Key::ArrowRight, egui::Modifiers::NONE)],
    );
    let after_a = output.platform_output.ime.unwrap().cursor_rect.center();
    let _ = frame_with(
        app,
        vec![key_event(egui::Key::ArrowRight, egui::Modifiers::NONE); 4],
    );
    let mut click_then_shift = primary_pointer_events(after_a, true);
    click_then_shift.extend([
        egui::Event::ModifiersChanged(egui::Modifiers::SHIFT),
        key_event(egui::Key::ArrowRight, egui::Modifiers::SHIFT),
        egui::Event::ModifiersChanged(egui::Modifiers::NONE),
    ]);
    let _ = frame_with(app, click_then_shift);
    let _ = frame_with(app, primary_pointer_events(after_a, false));
    let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
    let _ = type_keys(app, &ctx, "X", KEYSTROKE_GAP);
    assert_eq!(app.edit_name, "AXha");

    // egui defers backward focus traversal until the next pass. Check that
    // the pre-render close guard agrees with the edit on that next pass.
    let _ = press_key(app, &ctx, egui::Key::Tab);
    let _ = frame_with(app, vec![key_event(egui::Key::Tab, egui::Modifiers::SHIFT)]);
    let events = vec![key_event(egui::Key::H, egui::Modifiers::CTRL)];
    let guarded = app.has_editor_input(&ctx, &events);
    let _ = frame_with(app, events);
    assert!(field_focused(&ctx, TITLE_INPUT_ID));
    assert_ne!(app.edit_name, "AXha");
    assert!(guarded, "the pending deletion must prevent a hidden close");
}

#[test]
fn native_close_waits_for_an_ime_commit_batched_with_a_field_press() {
    let (mut harness, _events) = make_app_with_event_tx();
    let app = &mut harness.app;
    let ctx = egui::Context::default();
    app.properties_drawer_open = true;
    let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
    let pos = ctx
        .read_response(egui::Id::new(PROPERTIES_TAGS_INPUT_ID))
        .unwrap()
        .rect
        .center();
    let mut input = input_at(LANGUAGE_COMBO_FRAME_WIDTH);
    input.events = primary_pointer_events(pos, true);
    input.events.extend([
        egui::Event::Ime(egui::ImeEvent::Preedit {
            text: "に".into(),
            active_range_chars: None,
        }),
        egui::Event::Ime(egui::ImeEvent::Commit("日".into())),
    ]);
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .events
        .push(egui::ViewportEvent::Close);
    let output = run_full_update_with_input(app, &ctx, input);
    assert!(output.viewport_output[&egui::ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::CancelClose));
    let _ = render_at(app, &ctx, LANGUAGE_COMBO_FRAME_WIDTH);
    assert!(app.deferred_discovery_events.is_empty());
    assert_eq!(app.edit_tags, "日");
    assert!(matches!(recv_cmd(&harness.cmd_rx),
        CoreCmd::UpdatePasteMeta { tags: Some(tags), .. } if tags == ["日"]
    ));
}
