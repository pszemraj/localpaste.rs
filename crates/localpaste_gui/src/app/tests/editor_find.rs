//! Current-paste find behavior and sidebar search handoff regressions.

use super::*;
use crate::app::editor_find::FindTarget;

#[test]
fn editor_find_selects_first_match_and_wraps_navigation() {
    let mut harness = make_app();
    harness
        .app
        .reset_virtual_editor("alpha needle beta needle gamma");

    harness.app.open_editor_find();
    for query in ["n", "ne", "nee", "need", "needl", "needle"] {
        harness.app.set_editor_find_query(query.to_string());
        assert_eq!(harness.app.editor_find.active_match, Some(0), "{query}");
        assert_eq!(
            harness.app.virtual_editor_state.selection_range(),
            Some(6..6 + query.len()),
            "growing a query must retain the match at its selection start"
        );
    }

    assert_eq!(harness.app.editor_find.matches, vec![6..12, 18..24]);
    assert_eq!(harness.app.editor_find.active_match, Some(0));
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(6..12)
    );
    assert!(harness.app.virtual_cursor_reveal.is_some());

    harness.app.select_editor_find_match(FindTarget::Next);
    assert_eq!(harness.app.editor_find.active_match, Some(1));
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(18..24)
    );

    harness.app.select_editor_find_match(FindTarget::Next);
    assert_eq!(harness.app.editor_find.active_match, Some(0));
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(6..12)
    );

    harness.app.select_editor_find_match(FindTarget::Previous);
    assert_eq!(harness.app.editor_find.active_match, Some(1));
    harness.app.close_editor_find();
    harness.app.virtual_editor_state.set_cursor(3, 3);
    harness.app.open_editor_find();
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(6..12)
    );
}

#[test]
fn editor_find_rebuilds_after_buffer_revision_changes() {
    let mut harness = make_app();
    harness.app.reset_virtual_editor("needle alpha");
    harness.app.open_editor_find();
    harness.app.set_editor_find_query("needle".to_string());
    assert_eq!(harness.app.editor_find.matches, vec![0..6]);

    let len = harness.app.virtual_editor_buffer.len_chars();
    harness
        .app
        .virtual_editor_buffer
        .replace_char_range(len..len, " needle")
        .expect("append text");

    harness.app.select_editor_find_match(FindTarget::Next);
    assert_eq!(harness.app.editor_find.matches, vec![0..6, 13..19]);
    harness.app.virtual_editor_state.set_cursor(0, 19);
    harness.app.select_editor_find_match(FindTarget::Next);
    assert_eq!(harness.app.editor_find.active_match, Some(0));
    harness.app.apply_virtual_commands(
        &egui::Context::default(),
        &[VirtualInputCommand::InsertText("needle".into())],
    );
    harness.app.select_editor_find_match(FindTarget::Next);
    assert_eq!(harness.app.editor_find.active_match, Some(1));
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(13..19)
    );
}

#[test]
fn editor_find_selects_first_match_after_switching_pastes() {
    for scope in [SearchScope::All, SearchScope::Title] {
        let mut harness = make_app();
        harness.app.search_scope = scope;
        harness.app.reset_virtual_editor("needle old needle");
        harness.app.open_editor_find();
        harness.app.set_editor_find_query("needle".into());
        harness.app.select_editor_find_match(FindTarget::Next);
        let paste = Paste::new("new needle then needle".into(), "Next paste".into());
        harness.app.select_loaded_paste(paste);
        let ctx = egui::Context::default();
        run_full_update(&mut harness.app, &ctx, vec![]);
        assert_eq!(harness.app.editor_find.active_match, Some(0));
        assert_eq!(
            harness.app.virtual_editor_state.selection_range(),
            Some(4..10)
        );
        harness.app.select_editor_find_match(FindTarget::Next);
        assert_eq!(
            harness.app.virtual_editor_state.selection_range(),
            Some(16..22)
        );
    }
}

#[test]
fn editor_find_reopen_with_saved_query_selects_active_match() {
    let mut harness = make_app();
    harness.app.editor_find.query = "needle".to_string();
    harness.app.reset_virtual_editor("alpha needle beta");

    harness.app.open_editor_find();

    assert_eq!(harness.app.editor_find.active_match, Some(0));
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(6..12)
    );
    let ctx = egui::Context::default();
    run_full_update(&mut harness.app, &ctx, vec![]);
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
    );
    assert!(!harness.app.editor_find.open);
    assert_eq!(harness.app.editor_find.query, "needle");
    harness.app.open_editor_find();
    assert_eq!(harness.app.editor_find.active_match, Some(0));
}

#[test]
fn editor_find_escape_returns_focus_and_allows_replacing_the_match() {
    let mut harness = make_app();
    harness.app.reset_virtual_editor("alpha needle beta");
    harness.app.open_editor_find();
    harness.app.set_editor_find_query("needle".to_string());
    let ctx = egui::Context::default();
    run_full_update(&mut harness.app, &ctx, vec![]);
    assert!(ctx.memory(|m| m.has_focus(egui::Id::new(EDITOR_FIND_INPUT_ID))));

    run_full_update(
        &mut harness.app,
        &ctx,
        vec![key_event(egui::Key::Escape, egui::Modifiers::NONE)],
    );

    assert!(!harness.app.editor_find.open);
    assert_eq!(harness.app.editor_find.query, "needle");
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(6..12)
    );
    assert!(ctx.memory(|m| m.has_focus(egui::Id::new(VIRTUAL_EDITOR_ID))));
    run_full_update(
        &mut harness.app,
        &ctx,
        vec![egui::Event::Text("replacement".to_string())],
    );
    assert_eq!(harness.app.active_snapshot(), "alpha replacement beta");

    harness
        .app
        .reset_virtual_editor("needle one needle two needle");
    harness.app.open_editor_find();
    harness
        .app
        .apply_virtual_commands(&ctx, &[VirtualInputCommand::InsertText("x".into())]);
    harness.app.select_editor_find_match(FindTarget::Next);
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(6..12)
    );
}

#[test]
fn sidebar_full_text_query_primes_current_paste_find() {
    let mut harness = make_app();
    harness.app.search_query = "target".to_string();
    let paste = Paste::new(
        "first line\nsecond target line\n".to_string(),
        "Has body match".to_string(),
    );

    harness.app.select_loaded_paste(paste);

    assert!(harness.app.editor_find.open);
    assert_eq!(harness.app.editor_find.query, "target");
    assert_eq!(harness.app.editor_find.matches, vec![18..24]);
    harness.app.search_query = "second".into();
    harness.app.prime_editor_find_from_sidebar_query();
    assert_eq!(harness.app.editor_find.query, "second");
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(11..17)
    );
    harness.app.search_query = "target".into();
    harness.app.prime_editor_find_from_sidebar_query();
    assert_eq!(
        harness.app.virtual_editor_state.selection_range(),
        Some(18..24)
    );
}

#[test]
fn sidebar_metadata_only_query_does_not_open_editor_find() {
    let mut harness = make_app();
    harness.app.search_query = "metadata-only".to_string();
    let paste = Paste::new("body content".to_string(), "Metadata only".to_string());

    harness.app.select_loaded_paste(paste);

    assert!(!harness.app.editor_find.open);
    assert!(harness.app.editor_find.matches.is_empty());
}
