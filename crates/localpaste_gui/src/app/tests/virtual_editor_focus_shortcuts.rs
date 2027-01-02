//! Virtual editor focus shortcut ownership tests.

use super::virtual_editor_focus_support::*;
use super::*;
use crate::app::virtual_editor::PlatformFlavor;

#[test]
fn native_paste_only_chords_route_without_a_v_key_event() {
    for (explicit, include_key) in [(false, false), (true, false), (false, true), (true, true)] {
        let (mut harness, _tx) = make_app_with_event_tx();
        harness.app.reset_virtual_editor("original");
        let ctx = egui::Context::default();
        configure_virtual_editor_test_ctx(&ctx);
        harness.app.focus_editor_next = true;
        run_full_update_with_input(
            &mut harness.app,
            &ctx,
            egui::RawInput {
                screen_rect: Some(screen_rect()),
                ..Default::default()
            },
        );
        assert_editor_focus(&ctx);
        let modifiers = egui::Modifiers {
            shift: explicit,
            ..primary_command_modifiers()
        };
        let mut events = vec![];
        if include_key {
            events.push(key_event(egui::Key::V, modifiers));
        }
        events.push(egui::Event::Paste("clip".into()));
        let output = run_full_update_with_input(
            &mut harness.app,
            &ctx,
            egui::RawInput {
                screen_rect: Some(screen_rect()),

                events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
                    .chain(events)
                    .collect(),
                ..Default::default()
            },
        );
        // Both chords insert once into the focused editor.
        assert!(
            !harness
                .cmd_rx
                .try_iter()
                .any(|command| matches!(command, CoreCmd::CreatePaste { .. })),
            "shift={explicit} key={include_key}"
        );
        assert_eq!(harness.app.active_snapshot(), "cliporiginal");
        assert!(!output.viewport_output.values().any(|viewport| viewport
            .commands
            .iter()
            .any(|command| matches!(command, egui::ViewportCommand::RequestPaste))));
    }
}

#[test]
fn native_plain_paste_supersedes_a_canceled_clipboard_request() {
    let mut harness = make_app();
    harness.app.reset_virtual_editor("original");
    let ctx = egui::Context::default();
    configure_virtual_editor_test_ctx(&ctx);
    harness.app.focus_editor_next = true;
    run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            ..Default::default()
        },
    );
    harness.app.request_paste_as_new(&ctx);
    harness.app.cancel_paste_as_new_intent();
    run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),

            events: std::iter::once(egui::Event::ModifiersChanged(primary_command_modifiers()))
                .chain(vec![egui::Event::Paste("fresh".into())])
                .collect(),
            ..Default::default()
        },
    );
    assert_eq!(harness.app.active_snapshot(), "freshoriginal");
    assert!(!harness
        .cmd_rx
        .try_iter()
        .any(|command| matches!(command, CoreCmd::CreatePaste { .. })));
}

#[test]
fn native_shift_paste_respects_version_and_restore_fences() {
    for fence in ["history", "diff", "restore"] {
        let (mut harness, _tx) = make_app_with_event_tx();
        harness.app.reset_virtual_editor("original");
        let ctx = egui::Context::default();
        harness.app.focus_editor_next = true;
        run_discovery_frame_once(&mut harness.app, &ctx, vec![]);
        match fence {
            "history" => harness.app.version_ui.history_modal_open = true,
            "diff" => harness.app.version_ui.diff_modal_open = true,
            _ => {
                harness.app.version_ui.history_restore_in_flight_paste_id =
                    harness.app.selected_id.clone();
            }
        }
        run_discovery_frame_with_modifiers(
            &mut harness.app,
            &ctx,
            vec![egui::Event::Paste("blocked".into())],
            primary_command_modifiers() | egui::Modifiers::SHIFT,
        );
        assert_eq!(harness.app.active_snapshot(), "original", "{fence}");
        assert_eq!(
            harness.app.paste_as_new_intent,
            PasteAsNewIntent::Idle,
            "{fence}"
        );
        assert!(!harness.cmd_rx.try_iter().any(|command| matches!(
            command,
            CoreCmd::CreatePaste { .. } | CoreCmd::UpdatePasteVirtual { .. }
        )));
    }
}

#[test]
fn native_paste_preserves_focused_metadata_and_shift_paste_targets_editor() {
    for (input_id, explicit) in [
        (TITLE_INPUT_ID, false),
        (TITLE_INPUT_ID, true),
        (PROPERTIES_NAME_INPUT_ID, false),
        (PROPERTIES_NAME_INPUT_ID, true),
        (PROPERTIES_TAGS_INPUT_ID, false),
        (PROPERTIES_TAGS_INPUT_ID, true),
    ] {
        let mut harness = make_app();
        let ctx = egui::Context::default();
        harness.app.edit_name = "original title".into();
        harness.app.edit_tags = "original tag".into();
        harness.app.properties_drawer_open = true;
        run_discovery_frame_once(&mut harness.app, &ctx, vec![]);
        let id = egui::Id::new(input_id);
        ctx.memory_mut(|memory| memory.request_focus(id));
        run_discovery_frame_once(&mut harness.app, &ctx, vec![]);
        assert!(ctx.memory(|memory| memory.has_focus(id)), "{input_id}");
        let before = (harness.app.edit_name.clone(), harness.app.edit_tags.clone());
        run_discovery_frame_with_modifiers(
            &mut harness.app,
            &ctx,
            vec![egui::Event::Paste("clip".into())],
            egui::Modifiers {
                shift: explicit,
                ..primary_command_modifiers()
            },
        );
        assert!(!harness
            .cmd_rx
            .try_iter()
            .any(|command| matches!(command, CoreCmd::CreatePaste { .. })));
        if explicit {
            // Shift+V appends to the open paste rather than the focused field.
            assert_eq!(harness.app.edit_name, before.0, "{input_id}");
            assert_eq!(harness.app.edit_tags, before.1, "{input_id}");
            assert_eq!(harness.app.active_snapshot(), "content\nclip", "{input_id}");
        } else {
            if input_id == PROPERTIES_TAGS_INPUT_ID {
                assert!(harness.app.edit_tags.contains("clip"));
            } else {
                assert!(harness.app.edit_name.contains("clip"));
            }
            assert_eq!(harness.app.active_snapshot(), "content");
        }
    }
}

#[test]
fn focused_home_end_keys_do_not_break_follow_on_vertical_arrows() {
    with_platform(PlatformFlavor::Other, || {
        let mut harness = make_app();
        configure_virtual_editor_with_wrap(
            &mut harness.app,
            "0123456789\nshort\nabcdefghij\n",
            400.0,
        );

        let ctx = egui::Context::default();
        configure_virtual_editor_test_ctx(&ctx);
        let editor_id = egui::Id::new(VIRTUAL_EDITOR_ID);
        ctx.memory_mut(|m| m.request_focus(editor_id));
        set_virtual_cursor_at(&mut harness.app, 1, 2);

        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::Home, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert!(ctx.memory(|m| m.has_focus(editor_id)));
        assert_cursor_line_col(&harness.app, (1, 0));

        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowUp, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (0, 0));

        set_virtual_cursor_at(&mut harness.app, 1, 2);
        let _ = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::Home, egui::Modifiers::default())],
        );
        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowDown, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (2, 0));

        set_virtual_cursor_at(&mut harness.app, 1, 2);
        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::End, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert!(ctx.memory(|m| m.has_focus(editor_id)));
        assert_cursor_line_col(&harness.app, (1, 5));

        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowUp, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (0, 5));

        set_virtual_cursor_at(&mut harness.app, 1, 2);
        let _ = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::End, egui::Modifiers::default())],
        );
        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowDown, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (2, 5));
    });
}

#[test]
fn focused_mac_line_boundary_keys_do_not_break_follow_on_vertical_arrows() {
    with_platform(PlatformFlavor::Mac, || {
        let mut harness = make_app();
        configure_virtual_editor_with_wrap(
            &mut harness.app,
            "0123456789\nshort\nabcdefghij\n",
            400.0,
        );

        let ctx = egui::Context::default();
        configure_virtual_editor_test_ctx(&ctx);
        let editor_id = egui::Id::new(VIRTUAL_EDITOR_ID);
        let command = egui::Modifiers {
            command: true,
            ..Default::default()
        };
        ctx.memory_mut(|m| m.request_focus(editor_id));
        set_virtual_cursor_at(&mut harness.app, 1, 2);

        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowLeft, command)],
        );
        assert!(focus_active_pre);
        assert!(ctx.memory(|m| m.has_focus(editor_id)));
        assert_cursor_line_col(&harness.app, (1, 0));

        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowUp, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (0, 0));

        set_virtual_cursor_at(&mut harness.app, 1, 2);
        let _ = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowLeft, command)],
        );
        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowDown, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (2, 0));

        set_virtual_cursor_at(&mut harness.app, 1, 2);
        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowRight, command)],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (1, 5));

        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowUp, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (0, 5));

        set_virtual_cursor_at(&mut harness.app, 1, 2);
        let _ = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowRight, command)],
        );
        let focus_active_pre = run_virtual_editor_frame(
            &mut harness.app,
            &ctx,
            vec![key_event(egui::Key::ArrowDown, egui::Modifiers::default())],
        );
        assert!(focus_active_pre);
        assert_cursor_line_col(&harness.app, (2, 5));
    });
}

#[test]
fn ctrl_home_after_clicking_into_editor_stays_in_editor() {
    let mut harness = make_app();
    harness
        .app
        .reset_virtual_editor("alpha\nbeta gamma\ndelta\n");

    let ctx = egui::Context::default();
    configure_virtual_editor_test_ctx(&ctx);
    let selected_before = harness.app.selected_id.clone();

    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            ..Default::default()
        },
    );
    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: primary_click_events(editor_body_click_pos()),
            ..Default::default()
        },
    );
    assert_editor_focus(&ctx);

    set_virtual_cursor_at(&mut harness.app, 1, 5);
    let modifiers = primary_command_modifiers();
    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
                .chain(vec![key_event(egui::Key::Home, modifiers)])
                .collect(),

            ..Default::default()
        },
    );

    assert_editor_focus(&ctx);
    assert_no_chrome_focus(&ctx, "ctrl-home after click");
    assert_eq!(harness.app.selected_id, selected_before);
    assert_eq!(harness.app.virtual_editor_state.cursor(), 0);
    assert!(harness.app.virtual_editor_state.selection_range().is_none());
}

#[test]
fn ctrl_home_after_search_focus_and_editor_click_stays_in_editor() {
    let mut harness = make_app();
    harness
        .app
        .reset_virtual_editor("alpha\nbeta gamma\ndelta\n");

    let ctx = egui::Context::default();
    configure_virtual_editor_test_ctx(&ctx);
    let selected_before = harness.app.selected_id.clone();

    harness.app.search_focus_requested = true;
    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            ..Default::default()
        },
    );
    assert!(ctx.memory(|m| m.has_focus(egui::Id::new(SEARCH_INPUT_ID))));

    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: primary_click_events(editor_body_click_pos()),
            ..Default::default()
        },
    );
    assert_editor_focus(&ctx);

    set_virtual_cursor_at(&mut harness.app, 1, 5);
    let modifiers = primary_command_modifiers();
    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
                .chain(vec![key_event(egui::Key::Home, modifiers)])
                .collect(),

            ..Default::default()
        },
    );

    assert_editor_focus(&ctx);
    assert_no_chrome_focus(&ctx, "ctrl-home after search refocus");
    assert_eq!(harness.app.selected_id, selected_before);
    assert_eq!(harness.app.virtual_editor_state.cursor(), 0);
    assert!(harness.app.virtual_editor_state.selection_range().is_none());
}

#[test]
fn ctrl_home_after_title_focus_and_editor_click_stays_in_editor() {
    let mut harness = make_app();
    harness
        .app
        .reset_virtual_editor("alpha\nbeta gamma\ndelta\n");

    let ctx = egui::Context::default();
    configure_virtual_editor_test_ctx(&ctx);
    let selected_before = harness.app.selected_id.clone();

    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            ..Default::default()
        },
    );
    ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(TITLE_INPUT_ID)));
    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            ..Default::default()
        },
    );
    assert!(ctx.memory(|m| m.has_focus(egui::Id::new(TITLE_INPUT_ID))));

    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: primary_click_events(editor_body_click_pos()),
            ..Default::default()
        },
    );
    assert_editor_focus(&ctx);

    set_virtual_cursor_at(&mut harness.app, 1, 5);
    let modifiers = primary_command_modifiers();
    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
                .chain(vec![key_event(egui::Key::Home, modifiers)])
                .collect(),

            ..Default::default()
        },
    );

    assert_editor_focus(&ctx);
    assert_no_chrome_focus(&ctx, "ctrl-home after title refocus");
    assert_eq!(harness.app.selected_id, selected_before);
    assert_eq!(harness.app.virtual_editor_state.cursor(), 0);
    assert!(harness.app.virtual_editor_state.selection_range().is_none());
}

#[test]
fn ctrl_home_after_command_palette_close_and_editor_click_stays_in_editor() {
    let mut harness = make_app();
    harness
        .app
        .reset_virtual_editor("alpha\nbeta gamma\ndelta\n");

    let ctx = egui::Context::default();
    configure_virtual_editor_test_ctx(&ctx);
    let selected_before = harness.app.selected_id.clone();

    harness.app.command_palette_open = true;
    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            ..Default::default()
        },
    );
    // Query focus waits until the cold window publishes a visible widget.
    assert!(!ctx.memory(|m| m.has_focus(egui::Id::new(COMMAND_PALETTE_INPUT_ID))));
    run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            ..Default::default()
        },
    );
    assert!(ctx.memory(|m| m.has_focus(egui::Id::new(COMMAND_PALETTE_INPUT_ID))));

    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: vec![key_event(egui::Key::Escape, egui::Modifiers::default())],
            ..Default::default()
        },
    );
    assert!(!harness.app.command_palette_open);

    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: primary_click_events(editor_body_click_pos()),
            ..Default::default()
        },
    );
    assert_editor_focus(&ctx);

    set_virtual_cursor_at(&mut harness.app, 1, 5);
    let modifiers = primary_command_modifiers();
    let _ = run_full_update_with_input(
        &mut harness.app,
        &ctx,
        egui::RawInput {
            screen_rect: Some(screen_rect()),
            events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
                .chain(vec![key_event(egui::Key::Home, modifiers)])
                .collect(),

            ..Default::default()
        },
    );

    assert_editor_focus(&ctx);
    assert_no_chrome_focus(&ctx, "ctrl-home after palette close");
    assert_eq!(harness.app.selected_id, selected_before);
    assert_eq!(harness.app.virtual_editor_state.cursor(), 0);
    assert!(harness.app.virtual_editor_state.selection_range().is_none());
}

#[test]
fn focused_editor_keeps_boundary_and_page_navigation_inside_chrome() {
    for platform in [PlatformFlavor::Other, PlatformFlavor::Mac] {
        with_platform(platform, || {
            let mut harness = make_app();
            harness
                .app
                .reset_virtual_editor("alpha beta\ngamma delta\nepsilon zeta\n");
            let ctx = egui::Context::default();
            configure_virtual_editor_test_ctx(&ctx);
            let selected_before = harness.app.selected_id.clone();
            ctx.memory_mut(|memory| {
                memory.request_focus(egui::Id::new(VIRTUAL_EDITOR_ID));
            });
            let _ = run_full_update_with_input(
                &mut harness.app,
                &ctx,
                egui::RawInput {
                    screen_rect: Some(screen_rect()),
                    ..Default::default()
                },
            );
            assert_editor_focus(&ctx);

            let plain = egui::Modifiers::default();
            let shift = egui::Modifiers {
                shift: true,
                ..Default::default()
            };
            let doc = platform_doc_modifiers(platform);
            let doc_shift = egui::Modifiers { shift: true, ..doc };
            let cases = [
                ("home", egui::Key::Home, plain, false),
                ("end", egui::Key::End, plain, false),
                ("shift-home", egui::Key::Home, shift, true),
                ("shift-end", egui::Key::End, shift, true),
                ("doc-home", egui::Key::Home, doc, false),
                ("doc-end", egui::Key::End, doc, false),
                ("doc-shift-home", egui::Key::Home, doc_shift, true),
                ("doc-shift-end", egui::Key::End, doc_shift, true),
                ("page-up", egui::Key::PageUp, plain, false),
                ("page-down", egui::Key::PageDown, plain, false),
                ("shift-page-up", egui::Key::PageUp, shift, true),
                ("shift-page-down", egui::Key::PageDown, shift, true),
            ];

            for (name, key, modifiers, should_select) in cases {
                set_virtual_cursor_at(&mut harness.app, 1, 5);
                harness.app.virtual_editor_state.clear_preferred_column();
                let _ = run_full_update_with_input(
                    &mut harness.app,
                    &ctx,
                    egui::RawInput {
                        screen_rect: Some(screen_rect()),
                        events: std::iter::once(egui::Event::ModifiersChanged(modifiers))
                            .chain(vec![key_event(key, modifiers)])
                            .collect(),

                        ..Default::default()
                    },
                );
                assert_editor_focus(&ctx);
                assert_no_chrome_focus(&ctx, name);
                assert_eq!(harness.app.selected_id, selected_before, "{name}");
                assert_eq!(
                    harness.app.virtual_editor_state.selection_range().is_some(),
                    should_select,
                    "{name} selection"
                );
            }
        });
    }
}

#[test]
fn word_selection_delete_keys_stay_in_focused_editor() {
    let cases = [
        (egui::Key::Backspace, "beta gamma"),
        (egui::Key::Delete, "beta gamma"),
    ];

    for (delete_key, expected_text) in cases {
        let mut harness = make_app();
        harness.app.reset_virtual_editor("alpha beta gamma");
        let ctx = egui::Context::default();
        configure_virtual_editor_test_ctx(&ctx);
        ctx.memory_mut(|m| m.request_focus(egui::Id::new(VIRTUAL_EDITOR_ID)));
        let _ = run_full_update_with_input(
            &mut harness.app,
            &ctx,
            egui::RawInput {
                screen_rect: Some(screen_rect()),
                ..Default::default()
            },
        );
        assert_editor_focus(&ctx);

        let word_select = focused_word_select_modifiers();
        let _ = run_full_update_with_input(
            &mut harness.app,
            &ctx,
            egui::RawInput {
                screen_rect: Some(screen_rect()),
                events: std::iter::once(egui::Event::ModifiersChanged(word_select))
                    .chain(vec![key_event(egui::Key::ArrowRight, word_select)])
                    .collect(),

                ..Default::default()
            },
        );
        assert_eq!(
            harness.app.virtual_editor_state.selection_range(),
            Some(0..6)
        );

        let _ = run_full_update_with_input(
            &mut harness.app,
            &ctx,
            egui::RawInput {
                screen_rect: Some(screen_rect()),
                events: vec![key_event(delete_key, egui::Modifiers::default())],
                ..Default::default()
            },
        );
        assert_editor_focus(&ctx);
        assert_eq!(harness.app.virtual_editor_buffer.to_string(), expected_text);
        assert!(harness.app.virtual_editor_state.selection_range().is_none());
        assert!(matches!(
            harness.cmd_rx.try_recv(),
            Err(TryRecvError::Empty)
        ));
    }
}

#[test]
fn ime_surrounding_deletion_uses_character_offsets_and_is_undoable() {
    let mut harness = make_app();
    let ctx = egui::Context::default();
    harness.app.reset_virtual_editor("aé🦀z");
    harness.app.focus_editor_next = true;
    run_full_update(&mut harness.app, &ctx, vec![]);
    harness
        .app
        .virtual_editor_state
        .restore_selection(2, None, 4);
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![egui::Event::Ime(egui::ImeEvent::DeleteSurrounding {
            before_chars: 1,
            after_chars: 1,
        })],
    );
    assert_eq!(harness.app.active_snapshot(), "az");
    assert_eq!(harness.app.virtual_editor_state.cursor(), 1);
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![command_key_event(egui::Key::Z)],
    );
    assert_eq!(harness.app.active_snapshot(), "aé🦀z");
}
