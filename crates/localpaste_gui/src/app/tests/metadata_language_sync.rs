//! Metadata saves racing a content save whose ack resolves the paste language.

use super::*;

const PYTHON_SOURCE: &str =
    "import os\n\ndef main():\n    print(os.getcwd())\n\nif __name__ == \"__main__\":\n    main()\n";

/// A harness editing an auto-language paste stored behind a real backend worker.
///
/// The harness keeps its command channel, so each test forwards commands and
/// applies replies in the order the race it covers needs.
struct LanguageSyncFixture {
    harness: TestHarness,
    backend: BackendHandle,
    db_path: String,
    _dir: TempDir,
}

impl LanguageSyncFixture {
    fn new() -> Self {
        Self::with_tags(Vec::new())
    }

    /// Seeds the store with tags as the API can supply them, before opening the draft.
    fn with_tags(tags: Vec<String>) -> Self {
        let mut harness = make_app();
        let dir = TempDir::new().expect("temp dir");
        let db_path = dir.path().join("db").to_string_lossy().into_owned();
        let db = Database::new(&db_path).expect("db");
        let mut paste = Paste::new_with_language(String::new(), "Untitled".into(), None, false);
        paste.id = "fresh".into();
        paste.tags = tags;
        db.pastes.create(&paste).expect("create paste");
        let backend = crate::backend::spawn_backend_with_locks_and_owner(
            db,
            10 * 1024 * 1024,
            harness.app.locks.clone(),
            harness.app.lock_owner_id.clone(),
        );
        assert!(harness.app.acquire_paste_lock("alpha"));
        harness.app.all_pastes = vec![test_summary("fresh", "Untitled", None, 0)];
        harness.app.pastes = harness.app.all_pastes.clone().into();
        harness.app.select_loaded_paste(paste);
        Self {
            harness,
            backend,
            db_path,
            _dir: dir,
        }
    }

    /// Sends the next app command to the worker and returns the worker's reply.
    fn forward(&mut self) -> CoreEvent {
        self.backend
            .cmd_tx
            .send(recv_cmd(&self.harness.cmd_rx))
            .expect("forward command");
        self.backend
            .evt_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("backend reply")
    }

    /// Types Python into the editor and dispatches its content save.
    fn save_python_content(&mut self) {
        let app = &mut self.harness.app;
        set_active_content(app, PYTHON_SOURCE);
        app.mark_dirty();
        app.save_now();
        assert!(app.save_in_flight);
    }

    /// Types a title, which dirties metadata as the title field does.
    fn type_title(&mut self, title: &str) {
        self.harness.app.edit_name = title.to_string();
        self.harness.app.metadata_dirty = true;
    }

    /// Stops the worker before opening a new database handle.
    fn reopen(self) -> (TempDir, Database) {
        let Self {
            harness,
            mut backend,
            db_path,
            _dir,
        } = self;
        backend
            .shutdown_and_join(true, Duration::from_secs(5))
            .expect("backend shutdown");
        drop(backend);
        drop(harness);
        (_dir, Database::new(&db_path).expect("reopen db"))
    }

    /// Reads the paste back from the reopened store.
    fn persisted(self) -> Paste {
        let (_dir, reopened) = self.reopen();
        reopened
            .pastes
            .get("fresh")
            .expect("read paste")
            .expect("paste exists")
    }
}

fn assert_python_ack(event: &CoreEvent) {
    match event {
        CoreEvent::PasteSaved { paste } => {
            assert_eq!(paste.language.as_deref(), Some("python"));
            assert!(!paste.language_is_manual, "detection retains auto mode");
        }
        other => panic!("expected PasteSaved, got {other:?}"),
    }
}

fn sent_language_fields(cmd: &CoreCmd) -> (Option<String>, Option<bool>) {
    match cmd {
        CoreCmd::UpdatePasteMeta {
            language,
            language_is_manual,
            ..
        } => (language.clone(), *language_is_manual),
        other => panic!("expected UpdatePasteMeta, got {other:?}"),
    }
}

#[test]
fn adding_a_tag_preserves_existing_api_tags_after_reopening_the_store() {
    let mut fixture =
        LanguageSyncFixture::with_tags(vec!["New York, NY".into(), "CLI".into(), "cli".into()]);
    let app = &mut fixture.harness.app;
    app.edit_tags.push_str(", extra");
    app.refresh_metadata_dirty();
    app.save_metadata_now();
    let ack = fixture.forward();
    fixture.harness.app.apply_event(ack);
    assert!(!fixture.harness.app.metadata_dirty);
    assert_eq!(
        fixture.persisted().tags,
        ["New York, NY", "CLI", "cli", "extra"]
    );
}

#[test]
fn explicit_save_while_a_title_write_is_pending_persists_the_latest_edit() {
    for (title, later) in [
        ("Untitled", None),
        ("Revised", None),
        ("Revised", Some("Later")),
    ] {
        let mut fixture = LanguageSyncFixture::new();
        fixture.type_title("First");
        fixture.harness.app.save_current_draft();
        let first = fixture.forward();
        fixture.type_title(title);
        fixture.harness.app.refresh_metadata_dirty();
        fixture.harness.app.save_current_draft();
        if let Some(text) = later {
            fixture.type_title(text);
        }
        fixture.harness.app.apply_event(first);
        let last = fixture.forward();
        fixture.harness.app.apply_event(last);
        if let Some(text) = later {
            assert_eq!(fixture.harness.app.edit_name, text);
            assert_eq!(fixture.harness.app.draft_status(), SaveStatus::Dirty);
        } else {
            assert_eq!(fixture.harness.app.draft_status(), SaveStatus::Saved);
        }
        assert_eq!(fixture.persisted().name, title);
    }
}

#[test]
fn title_commit_after_a_content_ack_keeps_the_detected_language() {
    let mut fixture = LanguageSyncFixture::new();
    fixture.save_python_content();
    let content_ack = fixture.forward();
    assert_python_ack(&content_ack);

    // The title is being typed when the content ack arrives.
    fixture.type_title("Script");
    fixture.harness.app.apply_event(content_ack);
    let app = &fixture.harness.app;
    assert_eq!(app.edit_language.as_deref(), Some("python"));
    assert!(!app.edit_language_is_manual);
    assert_eq!(app.edit_name, "Script", "the typed title stays");
    assert!(app.metadata_dirty);

    fixture.harness.app.save_metadata_now();
    let meta_ack = fixture.forward();
    fixture.harness.app.apply_event(meta_ack);
    let app = &fixture.harness.app;
    assert!(!app.metadata_dirty);
    assert_eq!(app.edit_language.as_deref(), Some("python"));

    let stored = fixture.persisted();
    assert_eq!(stored.name, "Script");
    assert_eq!(stored.language.as_deref(), Some("python"));
    assert!(!stored.language_is_manual);
}

#[test]
fn title_commit_before_a_content_ack_keeps_the_detected_language() {
    let mut fixture = LanguageSyncFixture::new();
    fixture.save_python_content();
    let content_cmd = recv_cmd(&fixture.harness.cmd_rx);

    fixture.type_title("Script");
    fixture.harness.app.edit_tags = "python,cli".into();
    fixture.harness.app.save_metadata_now();
    let meta_cmd = recv_cmd(&fixture.harness.cmd_rx);
    assert_eq!(
        sent_language_fields(&meta_cmd),
        (None, None),
        "an unchanged language is not sent"
    );

    // The worker answers in command order: content first, then metadata.
    for cmd in [content_cmd, meta_cmd] {
        fixture.backend.cmd_tx.send(cmd).expect("forward command");
    }
    let receive = || {
        fixture
            .backend
            .evt_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("backend reply")
    };
    let content_ack = receive();
    let meta_ack = receive();
    assert_python_ack(&content_ack);
    fixture.harness.app.apply_event(content_ack);
    fixture.harness.app.apply_event(meta_ack);
    let app = &fixture.harness.app;
    assert!(
        !app.metadata_dirty,
        "the saved draft leaves nothing to apply"
    );
    assert_eq!(app.edit_name, "Script");
    assert_eq!(app.edit_tags, "python, cli");
    assert_eq!(app.edit_language.as_deref(), Some("python"));

    let stored = fixture.persisted();
    assert_eq!(stored.name, "Script");
    assert_eq!(stored.tags, ["python", "cli"]);
    assert_eq!(stored.language.as_deref(), Some("python"));
    assert!(!stored.language_is_manual);
}

#[test]
fn new_editor_waits_for_tags_and_detection_without_stranding_input() {
    for newer_edit in [false, true] {
        let mut fixture = LanguageSyncFixture::new();
        let app = &mut fixture.harness.app;
        app.edit_tags = "python,cli".into();
        app.refresh_metadata_dirty();
        set_active_content(app, PYTHON_SOURCE);
        app.mark_dirty();
        app.create_new_paste();
        let mut input = vec![egui::Event::Text("next note".into())];
        app.retain_pending_editor_input(&egui::Context::default(), [&mut input]);
        assert!(input.is_empty());
        let created = fixture.forward();
        fixture.harness.app.apply_event(created);
        let content = fixture.forward();
        assert_python_ack(&content);
        fixture.harness.app.apply_event(content);
        if newer_edit {
            fixture.type_title("Updated during save");
        }
        let tags = fixture.forward();
        fixture.harness.app.apply_event(tags);
        if newer_edit {
            let latest = fixture.forward();
            assert!(matches!(latest, CoreEvent::PasteMetaSaved { .. }));
            fixture.harness.app.apply_event(latest);
        }
        let loaded = fixture.forward();
        assert!(matches!(loaded, CoreEvent::PasteLoaded { .. }));
        let app = &mut fixture.harness.app;
        app.apply_event(loaded);
        assert_eq!(
            app.take_ready_pending_editor_input().unwrap(),
            [egui::Event::Text("next note".into())]
        );
        assert!(app.pending_selection_id.is_none());
        let stored = fixture.persisted();
        assert_eq!(stored.tags, ["python", "cli"]);
        assert_eq!(stored.language.as_deref(), Some("python"));
        assert_eq!(
            stored.name,
            if newer_edit {
                "Updated during save"
            } else {
                "Untitled"
            }
        );
    }
}

#[test]
fn a_language_chosen_before_the_content_ack_still_saves() {
    let mut fixture = LanguageSyncFixture::new();
    fixture.save_python_content();
    let content_ack = fixture.forward();

    let app = &mut fixture.harness.app;
    app.edit_language = Some("rust".to_string());
    app.edit_language_is_manual = true;
    app.metadata_dirty = true;
    app.apply_event(content_ack);
    assert_eq!(
        app.edit_language.as_deref(),
        Some("rust"),
        "a staged choice is not replaced"
    );

    app.save_metadata_now();
    let meta_ack = fixture.forward();
    fixture.harness.app.apply_event(meta_ack);
    assert!(!fixture.harness.app.metadata_dirty);

    let stored = fixture.persisted();
    assert_eq!(stored.language.as_deref(), Some("rust"));
    assert!(stored.language_is_manual);
}

#[test]
fn switching_a_pinned_language_back_to_auto_still_clears_it() {
    let mut fixture = LanguageSyncFixture::new();
    fixture.save_python_content();
    let content_ack = fixture.forward();
    fixture.harness.app.apply_event(content_ack);
    assert_eq!(fixture.harness.app.edit_language.as_deref(), Some("python"));

    fixture.harness.app.edit_language_is_manual = true;
    fixture.harness.app.metadata_dirty = true;
    fixture.harness.app.save_metadata_now();
    let pinned = fixture.forward();
    assert!(matches!(&pinned, CoreEvent::PasteMetaSaved { paste } if paste.language_is_manual));
    fixture.harness.app.apply_event(pinned);

    let app = &mut fixture.harness.app;
    app.edit_language = None;
    app.edit_language_is_manual = false;
    app.metadata_dirty = true;
    app.save_metadata_now();
    let meta_ack = fixture.forward();
    fixture.harness.app.apply_event(meta_ack);

    let stored = fixture.persisted();
    assert_eq!(stored.language, None);
    assert!(!stored.language_is_manual);
}

#[test]
fn a_pending_pin_settles_before_the_next_body_save() {
    for keep_pin in [true, false] {
        let mut fixture = LanguageSyncFixture::new();
        let app = &mut fixture.harness.app;
        app.edit_language = Some("rust".into());
        app.edit_language_is_manual = true;
        app.refresh_metadata_dirty();
        app.save_metadata_now();
        let pin = fixture.forward();
        let app = &mut fixture.harness.app;
        set_active_content(app, PYTHON_SOURCE);
        app.mark_dirty();
        if keep_pin {
            app.save_current_draft();
        } else {
            app.edit_language = None;
            app.edit_language_is_manual = false;
            app.refresh_metadata_dirty();
            assert!(!app.metadata_dirty);
            assert!(app.dispatch_deferred_saves());
        }
        assert!(fixture.harness.cmd_rx.is_empty());
        app.apply_event(pin);
        if !keep_pin {
            assert!(app.dispatch_deferred_saves());
        }
        let ack = fixture.forward();
        assert!(matches!(ack, CoreEvent::PasteSaved { .. }));
        fixture.harness.app.apply_event(ack);
        assert_eq!(fixture.harness.app.draft_status(), SaveStatus::Saved);
        let saved = fixture.persisted();
        assert_eq!(saved.content, PYTHON_SOURCE);
        assert_eq!(saved.language_is_manual, keep_pin);
        assert_eq!(
            saved.language.as_deref(),
            Some(if keep_pin { "rust" } else { "python" })
        );
    }
}

#[test]
fn saving_a_new_body_and_language_together_preserves_the_previous_pin() {
    for mode in ["manual", "content timer", "metadata timer", "switch"] {
        let mut fixture = LanguageSyncFixture::new();
        let app = &mut fixture.harness.app;
        set_active_content(app, "fn main() {}");
        app.mark_dirty();
        app.edit_language = Some("rust".into());
        app.edit_language_is_manual = true;
        app.refresh_metadata_dirty();
        app.save_current_draft();
        while !fixture.harness.cmd_rx.is_empty() {
            let ack = fixture.forward();
            fixture.harness.app.apply_event(ack);
        }

        let app = &mut fixture.harness.app;
        assert!(app.selected_paste.as_ref().unwrap().language_is_manual);
        app.edit_language = None;
        app.edit_language_is_manual = false;
        app.refresh_metadata_dirty();
        set_active_content(app, PYTHON_SOURCE);
        app.mark_dirty();
        app.metadata_edit_at = Some(Instant::now());
        app.autosave_delay = Duration::ZERO;
        match mode {
            "manual" => app.save_current_draft(),
            "content timer" => app.maybe_autosave(),
            "metadata timer" => app.maybe_autosave_metadata(&egui::Context::default()),
            _ => assert!(app.dispatch_deferred_saves()),
        }
        let ack = fixture.forward();
        assert_python_ack(&ack);
        assert!(fixture.harness.cmd_rx.is_empty(), "{mode} split the save");
        let app = &mut fixture.harness.app;
        if mode == "manual" {
            app.edit_name = "Later".into();
        }
        app.apply_event(ack);
        assert_eq!(app.edit_language.as_deref(), Some("python"), "{mode}");
        assert_eq!(app.metadata_dirty, mode == "manual");
        assert!(!app.metadata_save_in_flight);
        let (_dir, db) = fixture.reopen();
        let saved = db.pastes.get("fresh").unwrap().unwrap();
        assert_eq!(saved.content, PYTHON_SOURCE);
        assert_eq!(saved.language.as_deref(), Some("python"));
        assert!(!saved.language_is_manual);
        let versions = db.pastes.list_versions("fresh", None).unwrap().unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].language.as_deref(), Some("rust"));
        assert!(versions[0].language_is_manual);
    }
}
