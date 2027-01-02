//! Field focus and Escape across body and language saves.

use super::*;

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

#[test]
fn autosave_pairs_body_and_language_without_accepting_focused_name_or_tags() {
    for (field, succeeds, blur) in [
        (TITLE_INPUT_ID, true, false),
        (TITLE_INPUT_ID, false, true),
        (PROPERTIES_NAME_INPUT_ID, false, false),
        (PROPERTIES_NAME_INPUT_ID, false, true),
    ] {
        let mut harness = make_app();
        let app = &mut harness.app;
        let ctx = egui::Context::default();
        app.properties_drawer_open = true;
        load_language(app, None, false);
        app.edit_name = "Earlier draft".into();
        app.edit_tags = "staged tag".into();
        app.edit_language = Some("rust".into());
        app.edit_language_is_manual = true;
        app.refresh_metadata_dirty();
        set_active_content(app, "fn main() {}\n");
        app.mark_dirty();
        click_field(app, &ctx, field, Some("Z"));
        let typed_name = app.edit_name.clone();
        assert_ne!(typed_name, "Earlier draft");

        app.last_edit_at = Instant::now().checked_sub(app.autosave_delay);
        app.metadata_edit_at = app.last_edit_at;
        if succeeds {
            app.maybe_autosave_draft(&ctx);
        } else {
            app.service_autosave(&ctx);
        }
        let CoreCmd::UpdatePasteMeta {
            content: Some(content),
            name: None,
            tags: None,
            language: Some(language),
            language_is_manual: Some(true),
            ..
        } = recv_cmd(&harness.cmd_rx)
        else {
            panic!("expected a combined body and language write for {field}");
        };
        assert_eq!(content.to_string(), "fn main() {}\n");
        assert_eq!(language, "rust");

        if succeeds {
            let mut paste = app.selected_paste.clone().unwrap();
            paste.content = content.to_string();
            paste.language = Some(language);
            paste.language_is_manual = true;
            app.apply_event(CoreEvent::PasteSaved { paste });
            assert_eq!(app.save_status, SaveStatus::Saved);
            assert!(app.metadata_edit_at.is_some());
        } else {
            // A later edit owns a fresh timer even when this write fails.
            if !blur {
                app.edit_tags = "newer tag".into();
                app.metadata_edit_at = Some(Instant::now());
            }
            app.apply_event(CoreEvent::Error {
                source: crate::backend::CoreErrorSource::SaveContent,
                message: "write failed".into(),
            });
            assert_eq!(app.save_status, SaveStatus::Dirty);
            assert_eq!(app.last_edit_at, None);
            assert_eq!(app.metadata_edit_at.is_none(), blur);
        }
        assert!(field_focused(&ctx, field));
        assert_eq!(app.edit_name, typed_name);
        assert!(app.metadata_dirty);
        if blur {
            click_field(app, &ctx, SEARCH_INPUT_ID, None);
            app.maybe_autosave_draft(&ctx);
            // Toolbar blur explicitly applies the rename omitted from the
            // failed patch. Properties blur only changes focus.
            let expected = (field == TITLE_INPUT_ID).then_some(Some(typed_name));
            assert_eq!(
                saved_names(&harness.cmd_rx),
                expected.into_iter().collect::<Vec<_>>()
            );
            continue;
        }
        let _ = press_key(app, &ctx, egui::Key::Escape);
        assert_eq!(app.edit_name, "Earlier draft");
        assert_eq!(
            app.edit_tags,
            if succeeds { "staged tag" } else { "newer tag" }
        );
        assert_eq!(app.edit_language.as_deref(), Some("rust"));
        assert!(!metadata_save_dispatched(&harness.cmd_rx));
    }
}
