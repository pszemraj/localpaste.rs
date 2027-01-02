//! API-driven query refresh and stale response handling.

use super::*;
use crate::backend::CoreErrorSource;
use std::sync::atomic::Ordering;

fn query_reply(generation: u64, event: CoreEvent) -> CoreEvent {
    CoreEvent::QueryAt {
        generation,
        event: Box::new(event),
    }
}

#[test]
fn committed_api_writes_coalesce_and_reissue_open_queries() {
    let (mut harness, events) = make_app_with_event_tx();
    let app = &mut harness.app;
    let ctx = egui::Context::default();
    app.set_search_query("needle".into());
    app.search_last_input_at = None;
    app.open_paste_picker();
    app.set_paste_picker_query("needle".into());
    app.palette_search_last_sent = "needle".into();
    app.palette_search_last_input_at = None;
    app.palette_search_pending = true;
    app.palette_search_results = vec![test_summary("old", "Old match", None, 7)];
    let generation = app.backend.query_generation();
    events
        .send(query_reply(
            0,
            CoreEvent::PaletteSearchResults {
                scope: app.paste_picker_scope,
                query: "needle".into(),
                items: vec![test_summary("old", "In-flight match", None, 7)],
            },
        ))
        .unwrap();
    for _ in 0..2 {
        generation.fetch_add(1, Ordering::AcqRel);
        app.api_refresh.notify();
    }

    app.poll_background_work(&ctx);
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::ListPastes { folder_id: None }
    ));
    app.poll_background_work(&ctx);
    assert!(harness.cmd_rx.is_empty());
    assert_eq!(app.palette_search_results[0].name, "In-flight match");

    let item = test_summary("alpha", "New match", None, 7);
    app.apply_event(query_reply(
        0,
        CoreEvent::PasteList {
            items: vec![item.clone()],
        },
    ));
    app.maybe_dispatch_search(SearchSurface::Picker);
    app.maybe_dispatch_search(SearchSurface::Sidebar);
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::SearchPalette { query, .. } if query == "needle"
    ));
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::SearchPastes { query, .. } if query == "needle"
    ));
    app.apply_event(query_reply(
        0,
        CoreEvent::PaletteSearchResults {
            scope: app.paste_picker_scope,
            query: "needle".into(),
            items: vec![item],
        },
    ));
    assert_eq!(app.palette_search_results[0].name, "New match");
}

#[test]
fn queued_api_refresh_survives_in_flight_search_failures() {
    let (mut harness, events) = make_app_with_event_tx();
    let app = &mut harness.app;
    let ctx = egui::Context::default();
    app.set_search_query("needle".into());
    app.search_last_input_at = Some(Instant::now() - SEARCH_DEBOUNCE);
    app.maybe_dispatch_search(SearchSurface::Sidebar);
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::SearchPastes { .. }
    ));
    app.open_paste_picker();
    app.set_paste_picker_query("needle".into());
    app.palette_search_last_input_at = Some(Instant::now() - SEARCH_DEBOUNCE);
    app.maybe_dispatch_search(SearchSurface::Picker);
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::SearchPalette { .. }
    ));

    let generation = app.backend.current_local_query_generation();
    let failures = [
        CoreEvent::SearchFailed {
            collection: SidebarCollection::All,
            scope: app.search_scope,
            query: "needle".into(),
            folder_id: None,
            language: None,
            message: "Sidebar scan failed".into(),
        },
        CoreEvent::PaletteSearchFailed {
            scope: app.paste_picker_scope,
            query: "needle".into(),
            message: "Picker scan failed".into(),
        },
    ];
    for failure in failures {
        events.send(query_reply(generation, failure)).unwrap();
    }
    app.backend
        .query_generation()
        .fetch_add(1, Ordering::AcqRel);
    app.api_refresh.notify();
    app.poll_background_work(&ctx);
    app.maybe_dispatch_search(SearchSurface::Sidebar);
    app.maybe_dispatch_search(SearchSurface::Picker);
    let commands: Vec<_> = harness.cmd_rx.try_iter().collect();
    assert!(commands.iter().any(
        |command| matches!(command, CoreCmd::SearchPastes { query, .. } if query == "needle")
    ));
    assert!(commands.iter().any(
        |command| matches!(command, CoreCmd::SearchPalette { query, .. } if query == "needle")
    ));
}

#[test]
fn local_paste_writes_reissue_settled_picker_searches() {
    let mut saved = Paste::new("needle".into(), "Needle".into());
    saved.id = "alpha".into();
    let cases = [
        (
            SearchScope::Body,
            CoreEvent::PasteSaved {
                paste: saved.clone(),
            },
        ),
        (
            SearchScope::Title,
            CoreEvent::PasteMetaSaved {
                paste: saved.clone(),
            },
        ),
        (
            SearchScope::All,
            CoreEvent::PasteRestored {
                paste: saved,
                undo_token: "token".into(),
            },
        ),
    ];
    for (scope, event) in cases {
        let (mut harness, _events) = make_app_with_event_tx();
        let app = &mut harness.app;
        app.open_paste_picker();
        app.set_paste_picker_query("needle".into());
        app.set_paste_picker_scope(scope);
        app.palette_search_last_input_at = Some(Instant::now() - SEARCH_DEBOUNCE);
        app.maybe_dispatch_search(SearchSurface::Picker);
        assert!(matches!(
            recv_cmd(&harness.cmd_rx),
            CoreCmd::SearchPalette { .. }
        ));
        let previous = test_summary("beta", "Previous match", None, 7);
        let reply = |items| CoreEvent::PaletteSearchResults {
            scope,
            query: "needle".into(),
            items,
        };
        app.apply_event(reply(vec![previous.clone()]));
        app.paste_picker_selected_id = Some(previous.id.clone());

        app.apply_event(event);
        assert_eq!(app.palette_search_results[0].id, previous.id);
        app.maybe_dispatch_search(SearchSurface::Picker);
        assert_eq!(
            harness
                .cmd_rx
                .try_iter()
                .filter(|cmd| matches!(cmd,
                    CoreCmd::SearchPalette { query, scope: sent_scope, .. }
                        if query == "needle" && *sent_scope == scope
                ))
                .count(),
            1,
            "must refresh the existing {scope:?} query after a local write"
        );
        let saved = test_summary("alpha", "Saved match", None, 6);
        app.apply_event(reply(vec![saved, previous]));
        assert_eq!(app.palette_search_results[0].id, "alpha");
        assert_eq!(app.paste_picker_selected_id.as_deref(), Some("beta"));
    }
}

#[test]
fn stale_list_reply_schedules_refresh_after_local_save() {
    let (mut harness, _events) = make_app_with_event_tx();
    let app = &mut harness.app;
    app.request_refresh();
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::ListPastes { .. }
    ));
    let current = app.backend.current_local_query_generation();
    app.apply_event(query_reply(
        current.wrapping_sub(1),
        CoreEvent::PasteList { items: vec![] },
    ));
    assert_eq!(app.all_pastes[0].id, "alpha");
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::ListPastes { .. }
    ));
    let items = app.all_pastes.clone();
    app.apply_event(query_reply(current, CoreEvent::PasteList { items }));
    assert!(harness.cmd_rx.is_empty());
}

#[test]
fn api_list_refreshes_do_not_accumulate_ahead_of_a_paste_load() {
    let (mut harness, _events) = make_app_with_event_tx();
    let app = &mut harness.app;
    let ctx = egui::Context::default();
    let generation = app.backend.query_generation();
    for _ in 0..20 {
        generation.fetch_add(1, Ordering::AcqRel);
        app.api_refresh.notify();
        app.poll_background_work(&ctx);
    }
    assert!(app.select_paste("beta".into()));
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::ListPastes { .. }
    ));
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::GetPaste { id, .. } if id == "beta"
    ));
    assert!(harness.cmd_rx.is_empty());

    app.apply_event(query_reply(
        0,
        CoreEvent::Error {
            source: CoreErrorSource::ListPastes,
            message: "List failed".into(),
        },
    ));
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::ListPastes { .. }
    ));
    assert!(harness.cmd_rx.is_empty());
}

#[test]
fn refreshed_search_does_not_displace_dirty_editor_under_same_filters() {
    let mut harness = make_app();
    let app = &mut harness.app;
    app.set_search_query("needle".into());
    app.search_last_input_at = Some(Instant::now() - SEARCH_DEBOUNCE);
    app.maybe_dispatch_search(SearchSurface::Sidebar);
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::SearchPastes { query, .. } if query == "needle"
    ));
    app.note_sidebar_rows_filter();
    set_active_content(app, "unsaved draft");
    app.save_status = SaveStatus::Dirty;
    let item = test_summary("beta", "New match", None, 7);
    app.apply_event(CoreEvent::SearchResults {
        collection: app.active_collection.clone(),
        scope: app.search_scope,
        query: app.search_query.clone(),
        folder_id: None,
        language: None,
        items: vec![item],
    });
    assert_eq!(app.pastes[0].id, "beta");
    assert_eq!(app.selected_id.as_deref(), Some("alpha"));
    assert_eq!(app.active_snapshot(), "unsaved draft");
    assert!(harness.cmd_rx.is_empty());
}
