//! Paste list scrolling and selection across asynchronous refreshes.

use super::*;

#[test]
fn repeated_clicks_on_selected_delete_only_request_confirmation() {
    for button in 0..2 {
        let (mut harness, _) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        let output = run_frames(3, || run_discovery_frame_once(app, &ctx, vec![]));
        let delete_buttons = label_rects(&output, "Delete", |_| true);
        assert_eq!(delete_buttons.len(), 2);
        let delete = delete_buttons[button].center();
        for _ in 0..2 {
            click_primary(delete, None, |events| {
                run_discovery_frame_once(app, &ctx, events)
            });
            assert_eq!(
                app.confirmation,
                Some((app.active_buffer_epoch, DraftAction::Delete))
            );
            assert!(harness
                .cmd_rx
                .try_iter()
                .all(|cmd| !matches!(cmd, CoreCmd::DeletePaste { .. })));
        }
        let output = run_discovery_frame_once(app, &ctx, vec![]);
        let confirm = rendered_label_center(&output, "Delete paste");
        click_primary(confirm, None, |events| {
            run_discovery_frame_once(app, &ctx, events)
        });
        assert!(matches!(recv_cmd(&harness.cmd_rx), CoreCmd::DeletePaste { id } if id == "alpha"));
    }
}

/// Whether an exact text label is painted fully inside its clip rect.
///
/// # Arguments
/// - `output`: Frame output to search.
/// - `label`: Exact label text.
///
/// # Returns
/// `true` when some text shape with that content is entirely unclipped.
pub(super) fn row_is_visible(output: &egui::FullOutput, label: &str) -> bool {
    output.shapes.iter().any(|clipped| {
        if let egui::Shape::Text(text) = &clipped.shape {
            text.galley.job.text == label
                && clipped
                    .clip_rect
                    .contains_rect(egui::Rect::from_min_size(text.pos, text.galley.size()))
        } else {
            false
        }
    })
}

fn deliver_results(app: &mut LocalPasteApp, items: Vec<PasteSummary>) {
    app.paste_picker_sent_scope = app.paste_picker_scope;
    app.palette_search_last_sent = app.paste_picker_query.clone();
    app.apply_event(CoreEvent::PaletteSearchResults {
        query: app.paste_picker_query.clone(),
        scope: app.paste_picker_scope,
        items,
    });
}

#[test]
fn picker_selection_resets_reveal_first_result_after_loading() {
    for reset in [
        "reopen",
        "query",
        "scope",
        "clear query",
        "reopen during scroll",
    ] {
        let mut harness = make_app();
        let ctx = egui::Context::default();
        harness.app.ensure_style(&ctx);
        let items: Vec<_> = (0..40)
            .map(|index| {
                test_summary(
                    &format!("paste-{index}"),
                    &format!("Picker row {index}"),
                    Some("text"),
                    1,
                )
            })
            .collect();
        harness.app.all_pastes = items.clone();
        harness.app.open_paste_picker();
        harness.app.set_paste_picker_query("needle".into());
        deliver_results(&mut harness.app, items.clone());
        let mut time = 0.0;
        let mut render = |app: &mut LocalPasteApp, events| {
            time += if reset == "reopen during scroll" {
                1.0 / 60.0
            } else {
                0.5
            };
            run_ui(
                &ctx,
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1100.0, 800.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    let ctx = &ui.ctx().clone();
                    app.render_paste_picker(ctx)
                },
            )
        };
        render(&mut harness.app, vec![]);
        render(&mut harness.app, vec![]);
        for _ in 0..39 {
            render(
                &mut harness.app,
                vec![key_event(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            );
        }
        render(&mut harness.app, vec![]);
        let scrolled = render(&mut harness.app, vec![]);
        if reset != "reopen during scroll" {
            assert!(row_is_visible(&scrolled, "Picker row 39"), "{reset}");
        }
        assert!(!row_is_visible(&scrolled, "Picker row 0"), "{reset}");

        match reset {
            "reopen" | "reopen during scroll" => {
                harness.app.close_paste_picker();
                render(&mut harness.app, vec![]);
                harness.app.open_paste_picker();
            }
            "query" => harness.app.set_paste_picker_query("changed".into()),
            "scope" => harness.app.set_paste_picker_scope(SearchScope::Body),
            "clear query" => harness.app.set_paste_picker_query(String::new()),
            _ => unreachable!(),
        }
        // Loading can span several frames before any rows can consume a reset.
        render(&mut harness.app, vec![]);
        render(&mut harness.app, vec![]);
        if !harness.app.paste_picker_query.is_empty() {
            deliver_results(&mut harness.app, items);
        }
        render(&mut harness.app, vec![]);
        let reopened = render(&mut harness.app, vec![]);
        assert_eq!(
            harness.app.paste_picker_selected_id.as_deref(),
            Some("paste-0"),
            "{reset}"
        );
        assert!(row_is_visible(&reopened, "Picker row 0"), "{reset}");

        render(
            &mut harness.app,
            vec![
                egui::Event::PointerMoved(egui::pos2(550.0, 250.0)),
                egui::Event::MouseWheel {
                    phase: egui::TouchPhase::Move,
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -400.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        render(&mut harness.app, vec![]);
        let manually_scrolled = render(&mut harness.app, vec![]);
        assert_eq!(
            harness.app.paste_picker_selected_id.as_deref(),
            Some("paste-0"),
            "{reset}"
        );
        assert!(
            !row_is_visible(&manually_scrolled, "Picker row 0"),
            "{reset}: idle frames must preserve manual scrolling"
        );
    }
}

fn picker_refresh_rows() -> [PasteSummary; 3] {
    // The list sorts by recency. Inserting Gamma must move Beta off the second row.
    let now = Utc::now();
    let second = chrono::Duration::seconds(1);
    [
        test_summary_at("alpha", "Alpha", None, 7, now - second),
        test_summary_at("beta", "Beta", None, 1, now - second * 2),
        test_summary_at("gamma", "Gamma", None, 1, now),
    ]
}

#[test]
fn sidebar_and_diff_clicks_do_not_follow_a_reordered_row() {
    for diff in [false, true] {
        for (refresh, in_gap) in [
            (None, false),
            (Some(false), false),
            (Some(true), false),
            (None, true),
            (Some(false), true),
            (Some(true), true),
        ] {
            let (mut harness, _events) = make_app_with_event_tx();
            let ctx = egui::Context::default();
            let app = &mut harness.app;
            // All sidebar rows remain in the Earlier date group.
            let now = Utc::now() - chrono::Duration::days(30);
            let second = chrono::Duration::seconds(1);
            let alpha = test_summary_at("alpha", "Alpha", None, 7, now - second * 2);
            let beta = test_summary_at("beta", "Beta", None, 1, now - second);
            let gamma = test_summary_at("gamma", "Gamma", None, 1, now);
            let delta = test_summary_at("delta", "Delta", None, 1, now - second * 3);
            app.apply_event(CoreEvent::PasteList {
                items: vec![beta.clone(), alpha.clone(), delta.clone()],
            });
            if diff {
                app.open_diff_modal();
            }
            let rendered = run_frames(4, || run_discovery_frame_once(app, &ctx, vec![]));
            let beta_title = label_rects(&rendered, "Beta", |_| true).pop().unwrap();
            let mut pos = beta_title.center();
            if in_gap {
                let next_label = if diff { "Delta" } else { "Alpha" };
                let next = label_rects(&rendered, next_label, |p| {
                    (p.x - beta_title.left()).abs() < 0.5
                })
                .pop()
                .unwrap()
                .center();
                let gap = if diff {
                    ctx.global_style().spacing.item_spacing.y
                } else {
                    crate::app::ui::sidebar::SIDEBAR_ROW_SPACING
                };
                // Click in the half of the normal gap nearest Beta.
                pos.y = (pos.y + next.y) / 2.0 - gap / 4.0;
            }
            run_discovery_frame_once(app, &ctx, primary_pointer_events(pos, true));
            if let Some(render_before_release) = refresh {
                app.apply_event(CoreEvent::PasteList {
                    items: vec![gamma, beta, alpha, delta],
                });
                if render_before_release {
                    run_discovery_frame_once(app, &ctx, vec![]);
                }
            }
            run_discovery_frame_once(app, &ctx, primary_pointer_events(pos, false));
            let selected = if diff {
                app.version_ui.diff_target_id.as_deref()
            } else {
                app.selected_id.as_deref()
            };
            let expected = if refresh.is_none() {
                Some("beta")
            } else {
                (!diff).then_some("alpha")
            };
            assert_eq!(
                selected, expected,
                "diff={diff}, gap={in_gap}, refresh={refresh:?}"
            );
        }
    }
}

#[test]
fn picker_delete_click_stays_with_the_pressed_row_during_refresh() {
    for refresh in [None, Some(false), Some(true)] {
        let (mut harness, _events) = make_app_with_event_tx();
        let ctx = egui::Context::default();
        let app = &mut harness.app;
        let [alpha, beta, gamma] = picker_refresh_rows();
        app.all_pastes = vec![alpha.clone(), beta.clone()];
        app.open_paste_picker();

        for _ in 0..3 {
            run_discovery_frame_once(app, &ctx, vec![]);
        }
        let rendered = run_discovery_frame_once(app, &ctx, vec![]);
        let beta_row = label_rects(&rendered, "Beta", |_| true).pop().unwrap();
        let buttons = label_rects(&rendered, "Delete", |pos| {
            pos.x > beta_row.right() && beta_row.y_range().contains(pos.y)
        });
        assert_eq!(buttons.len(), 1);
        let pos = buttons[0].center();
        run_discovery_frame_once(app, &ctx, vec![egui::Event::PointerMoved(pos)]);
        run_discovery_frame_once(app, &ctx, primary_pointer_events(pos, true));

        if let Some(render_before_release) = refresh {
            app.apply_event(CoreEvent::PasteList {
                items: vec![gamma, alpha, beta],
            });
            assert_eq!(app.all_pastes[2].id, "beta");
            if render_before_release {
                run_discovery_frame_once(app, &ctx, vec![]);
            }
        }
        run_discovery_frame_once(app, &ctx, primary_pointer_events(pos, false));

        assert!(harness
            .cmd_rx
            .try_iter()
            .all(|cmd| !matches!(cmd, CoreCmd::DeletePaste { .. })));
        let output = run_discovery_frame_once(app, &ctx, vec![]);
        if refresh.is_none() {
            rendered_label_center(&output, "Delete paste");
            run_discovery_frame_once(
                app,
                &ctx,
                vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
            );
            assert!(app.paste_picker_open, "Escape only closes the delete menu");
            assert!(!egui::Popup::is_any_open(&ctx));
            assert!(harness
                .cmd_rx
                .try_iter()
                .all(|cmd| !matches!(cmd, CoreCmd::DeletePaste { .. })));
            run_discovery_frame_once(app, &ctx, vec![]);
            click_primary(pos, None, |events| {
                run_discovery_frame_once(app, &ctx, events)
            });
            let output = run_discovery_frame_once(app, &ctx, vec![]);
            let confirm = rendered_label_center(&output, "Delete paste");
            click_primary(confirm, None, |events| {
                run_discovery_frame_once(app, &ctx, events)
            });
        }
        let deletes: Vec<_> = harness
            .cmd_rx
            .try_iter()
            .filter_map(|cmd| match cmd {
                CoreCmd::DeletePaste { id } => Some(id),
                _ => None,
            })
            .collect();
        if refresh.is_some() {
            assert!(deletes.is_empty(), "{refresh:?}: {deletes:?}");
        } else {
            assert_eq!(deletes, ["beta"]);
        }
    }
}

#[test]
fn picker_gaps_open_the_nearer_row() {
    for (with_excerpt, in_action_column) in [(false, false), (false, true), (true, true)] {
        let (mut harness, _events) = make_app_with_event_tx();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        let [alpha, mut beta, _] = picker_refresh_rows();
        if with_excerpt {
            beta.match_excerpt = Some("short excerpt".into());
        }
        app.all_pastes = vec![alpha, beta];
        app.open_paste_picker();

        let output = run_frames(4, || run_discovery_frame_once(app, &ctx, vec![]));
        let alpha = label_rects(&output, "Alpha", |_| true).pop().unwrap();
        let beta = label_rects(&output, "Beta", |_| true).pop().unwrap();
        let x = if in_action_column {
            label_rects(&output, "Delete", |pos| {
                pos.x > beta.right() && beta.y_range().contains(pos.y)
            })[0]
                .center()
                .x
        } else {
            beta.center().x
        };
        let y = if with_excerpt {
            rendered_label_center(&output, "short excerpt").y
        } else {
            (alpha.bottom() + beta.top()) / 2.0 + 0.5
        };
        click_primary(egui::pos2(x, y), None, |events| {
            run_discovery_frame_once(app, &ctx, events)
        });
        assert!(
            !app.paste_picker_open,
            "excerpt={with_excerpt}, action column={in_action_column}"
        );
        let commands: Vec<_> = harness.cmd_rx.try_iter().collect();
        assert!(commands
            .iter()
            .all(|command| !matches!(command, CoreCmd::DeletePaste { .. })));
        assert!(commands
            .iter()
            .any(|command| { matches!(command, CoreCmd::GetPaste { id, .. } if id == "beta") }));
        assert!(!egui::Popup::is_any_open(&ctx));
    }
}

#[test]
fn picker_enter_preserves_highlight_on_reorder_and_skips_a_removed_target() {
    for searched in [false, true] {
        for target_removed in [false, true] {
            let (mut harness, _events) = make_app_with_event_tx();
            let ctx = egui::Context::default();
            let app = &mut harness.app;
            app.open_paste_picker();
            let [alpha, beta, gamma] = picker_refresh_rows();
            if searched {
                app.set_paste_picker_query("needle".into());
                deliver_results(app, vec![alpha.clone(), beta.clone()]);
            } else {
                app.all_pastes = vec![alpha.clone(), beta.clone()];
            }
            for _ in 0..3 {
                run_discovery_frame_once(app, &ctx, vec![]);
            }
            run_discovery_frame_once(
                app,
                &ctx,
                vec![key_event(egui::Key::ArrowDown, egui::Modifiers::NONE)],
            );
            assert_eq!(app.paste_picker_selected_id.as_deref(), Some("beta"));

            let refreshed = if target_removed {
                vec![gamma, alpha]
            } else {
                vec![gamma, alpha, beta]
            };
            if searched {
                deliver_results(app, refreshed);
            } else {
                app.apply_event(CoreEvent::PasteList { items: refreshed });
            }
            run_discovery_frame_once(
                app,
                &ctx,
                vec![key_event(egui::Key::Enter, egui::Modifiers::NONE)],
            );

            if target_removed {
                assert!(app.paste_picker_open);
                assert_eq!(app.selected_id.as_deref(), Some("alpha"));
                assert_eq!(app.paste_picker_selected_id.as_deref(), Some("gamma"));
            } else {
                assert!(!app.paste_picker_open);
                assert_eq!(app.selected_id.as_deref(), Some("beta"));
                assert!(harness
                    .cmd_rx
                    .try_iter()
                    .any(|cmd| matches!(cmd, CoreCmd::GetPaste { id, .. } if id == "beta")));
            }
        }
    }
}
