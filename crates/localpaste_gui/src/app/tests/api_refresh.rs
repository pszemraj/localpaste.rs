//! API-driven query refresh and stale response handling.

use super::*;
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
    app.open_paste_picker();
    app.set_paste_picker_query("needle".into());
    app.palette_search_last_sent = "needle".into();
    app.palette_search_pending = true;
    app.palette_search_results = vec![test_summary("old", "Old match", None, 7)];
    let generation = app.backend.query_generation();
    let stale = generation.load(Ordering::Acquire);
    events
        .send(query_reply(
            stale,
            CoreEvent::PaletteSearchResults {
                scope: app.paste_picker_scope,
                query: "needle".into(),
                items: vec![test_summary("old", "Old match", None, 7)],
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
    assert!(app.palette_search_results.is_empty());
    assert!(app.search_last_input_at.is_none());

    let item = test_summary("alpha", "New match", None, 7);
    let refreshed = generation.load(Ordering::Acquire);
    app.apply_event(query_reply(
        refreshed,
        CoreEvent::PasteList {
            items: vec![item.clone()],
        },
    ));
    app.maybe_dispatch_palette_search();
    app.maybe_dispatch_search();
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::SearchPalette { query, .. } if query == "needle"
    ));
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::SearchPastes { query, .. } if query == "needle"
    ));
    app.apply_event(query_reply(
        refreshed,
        CoreEvent::PaletteSearchResults {
            scope: app.paste_picker_scope,
            query: "needle".into(),
            items: vec![item],
        },
    ));
    assert_eq!(app.palette_search_results[0].name, "New match");
}

#[test]
fn stale_list_reply_schedules_refresh_after_local_save() {
    let (mut harness, _events) = make_app_with_event_tx();
    let app = &mut harness.app;
    let generation = app.backend.query_generation();
    let stale = generation.fetch_add(1, Ordering::AcqRel);
    let result = || query_reply(stale, CoreEvent::PasteList { items: vec![] });
    app.apply_event(result());
    assert_eq!(app.all_pastes[0].id, "alpha");

    app.poll_background_work(&egui::Context::default());
    assert!(matches!(
        recv_cmd(&harness.cmd_rx),
        CoreCmd::ListPastes { .. }
    ));
    app.apply_event(result());
    app.poll_background_work(&egui::Context::default());
    assert!(harness.cmd_rx.is_empty());
}

#[test]
fn refreshed_search_does_not_displace_dirty_editor_under_same_filters() {
    let mut harness = make_app();
    let app = &mut harness.app;
    app.set_search_query("needle".into());
    app.search_last_input_at = Some(Instant::now() - SEARCH_DEBOUNCE);
    app.maybe_dispatch_search();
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
