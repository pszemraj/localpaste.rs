//! App startup and initial session state.

use super::*;

/// Displays a startup error for desktop launches without a visible console.
fn show_startup_error(error: &localpaste_core::AppError) {
    tracing::error!(%error, "LocalPaste startup failed");
    rfd::MessageDialog::new()
        .set_title("LocalPaste could not start")
        .set_level(rfd::MessageLevel::Error)
        .set_description(error.to_string())
        .show();
}

impl LocalPasteApp {
    /// Construct a new app instance from the current environment config.
    ///
    /// Opens the embedded database, spawns the backend worker thread, and kicks
    /// off the initial list request so the UI has data to render on first paint.
    ///
    /// # Returns
    /// The initialized [`LocalPasteApp`] ready to be handed to `eframe`.
    ///
    /// # Errors
    /// Returns an error if the database path is invalid or the underlying store
    /// cannot be opened.
    pub(crate) fn new() -> Result<Self, localpaste_core::AppError> {
        Self::start().inspect_err(show_startup_error)
    }

    fn start() -> Result<Self, localpaste_core::AppError> {
        let mut config = Config::from_env().map_err(localpaste_core::AppError::StorageMessage)?;
        let db = config.open_runtime_database()?;
        let version_history_limit = db.paste_version_retention_limit();
        info!("native GUI opened database at {}", config.db_path);

        let locks = Arc::new(PasteLockManager::default());
        let server_db = db.share()?;
        let discovery = db
            .owned_directory()
            .map(|dir| dir.join(localpaste_core::API_ADDR_FILE_NAME));
        let state = AppState::with_locks(config.clone(), server_db, locks.clone());
        let allow_public = localpaste_core::config::env_flag_enabled("ALLOW_PUBLIC_ACCESS");
        if allow_public {
            warn!("Public access enabled - server will accept requests from any origin");
        }
        let lock_owner_id = crate::lock_owner::next_lock_owner_id("gui");
        let backend = spawn_backend_with_locks_and_owner(
            db,
            config.max_paste_size,
            locks.clone(),
            lock_owner_id.clone(),
        );
        let api_refresh = Arc::new(api_refresh::ApiRefresh::default());
        let notify = api_refresh.clone();
        let query_generation = backend.query_generation();
        let server = EmbeddedServer::start_with_mutation_callback(state, allow_public, move || {
            query_generation.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            notify.notify();
        })
        .inspect_err(|error| {
            warn!("Embedded API unavailable, continuing with local editing: {error}");
            // A previous process may have exited without unpublishing its endpoint.
            if let Some(path) = discovery {
                if let Err(err) = std::fs::remove_file(&path) {
                    if err.kind() != std::io::ErrorKind::NotFound {
                        warn!(
                            "Cannot clear stale API address at {}: {err}",
                            path.display()
                        );
                    }
                }
            }
        })
        .ok();
        let highlight_worker = spawn_highlight_worker();

        let mut app = Self::from_resources(
            &config,
            version_history_limit,
            backend,
            highlight_worker,
            locks,
            lock_owner_id,
            server,
        );
        app.api_refresh = api_refresh;
        app.perf_log_enabled = env_flag_enabled("LOCALPASTE_EDITOR_PERF_LOG");
        app.editor_input_trace_enabled = env_flag_enabled("LOCALPASTE_EDITOR_INPUT_TRACE");
        app.highlight_trace_enabled = env_flag_enabled("LOCALPASTE_HIGHLIGHT_TRACE");
        app.nav_probe = nav_probe::NavProbe::from_env();
        if !app.apply_nav_probe_seed_from_env() {
            app.request_refresh();
        }
        Ok(app)
    }

    /// Constructs session defaults from already-created runtime resources.
    ///
    /// # Arguments
    /// - `config`: Resolved database path and autosave settings.
    /// - `version_history_limit`: Retention limit read from the open database.
    /// - `backend`: Backend worker or test-channel handle.
    /// - `highlight_worker`: Existing syntax-highlighting worker.
    /// - `locks`: Shared edit-lock manager.
    /// - `lock_owner_id`: Owner used by this app's backend and edit locks.
    /// - `server`: Bound API server, or local editing only if startup failed.
    ///
    /// # Returns
    /// App state without environment reads, probe setup, or initial requests.
    pub(super) fn from_resources(
        config: &Config,
        version_history_limit: usize,
        backend: BackendHandle,
        highlight_worker: HighlightWorker,
        locks: Arc<PasteLockManager>,
        lock_owner_id: LockOwnerId,
        server: Option<EmbeddedServer>,
    ) -> Self {
        Self {
            backend,
            all_pastes: Vec::new(),
            pastes: SidebarRows::default(),
            selected_id: None,
            selected_paste: None,
            edit_name: String::new(),
            edit_language: None,
            edit_language_is_manual: false,
            edit_tags: String::new(),
            focused_tags_epoch: None,
            metadata_dirty: false,
            metadata_save_in_flight: false,
            metadata_save_request: None,
            editor_find: EditorFindState::default(),
            search_query: String::new(),
            search_scope: SearchScope::All,
            search_sent_scope: SearchScope::All,
            search_last_input_at: None,
            search_last_sent: String::new(),
            search_error: None,
            search_focus_requested: false,
            active_collection: SidebarCollection::All,
            active_language_filter: None,
            properties_drawer_open: false,
            sidebar_expanded: true,
            command_palette_open: false,
            command_palette_query: String::new(),
            command_palette_selected: 0,
            command_palette_highlight: None,
            paste_picker_open: false,
            paste_picker_query: String::new(),
            paste_picker_selected_id: None,
            paste_picker_scroll_reset_pending: false,
            paste_picker_select_query: false,
            paste_picker_scope: SearchScope::All,
            paste_picker_sent_scope: SearchScope::All,
            palette_search_results: Vec::new(),
            palette_search_last_sent: String::new(),
            palette_search_last_input_at: None,
            palette_search_pending: false,
            palette_search_error: None,
            pending_copy_action: None,
            palette_copy_request_id: 0,
            pending_selection_id: None,
            restored_selection_id: None,
            sidebar_revealed_id: None,
            sidebar_rows_filter: None,
            sidebar_revealed_filter: None,
            create_request_id: 0,
            pending_editor_open: None,
            pending_picker_selection_pin: None,
            picker_selection_pin: None,
            pending_delete_id: None,
            selected_delete_transition: None,
            clipboard_outgoing: None,
            active_buffer_epoch: 0,
            virtual_editor_buffer: RopeBuffer::new(""),
            virtual_editor_state: VirtualEditorState::default(),
            virtual_editor_history: VirtualEditorHistory::default(),
            closed_histories: VecDeque::new(),
            virtual_layout: WrapLayoutCache::default(),
            virtual_galley_cache: VirtualGalleyCache::default(),
            virtual_line_scratch: String::new(),
            virtual_caret_phase_start: Instant::now(),
            virtual_drag_active: false,
            virtual_pointer_press_modifiers: None,
            native_modifiers: egui::Modifiers::NONE,
            close_has_native_input: false,
            virtual_viewport_height: 0.0,
            virtual_line_height: 1.0,
            virtual_wrap_width: 0.0,
            virtual_pending_scroll_offset_y: None,
            virtual_cursor_reveal: None,
            virtual_viewport: EditorViewport::default(),
            virtual_paste_applied_this_frame: false,
            version_history_limit,
            version_ui: VersionUiState::default(),
            highlight_worker,
            highlight_pending: None,
            highlight_render: None,
            highlight_staged: None,
            highlight_staged_invalidation: None,
            highlight_version: 0,
            highlight_edit_hint: None,
            highlight_debounce_wake_at: None,
            db_path: config.db_path.clone(),
            locks,
            lock_owner_id,
            server,
            status: None,
            toasts: VecDeque::with_capacity(TOAST_LIMIT),
            pending_undo_restore_tokens: HashSet::new(),
            export_result_rx: None,
            backup_pending: false,
            save_status: SaveStatus::Saved,
            last_edit_at: None,
            metadata_edit_at: None,
            metadata_save_generation: 0,
            save_failed: false,
            confirmation: None,
            resume_editor_epoch: None,
            save_in_flight: false,
            save_request_revision: None,
            queued_save: None,
            backend_recovery_text: String::new(),
            backend_recovery_copied: false,
            autosave_delay: Duration::from_millis(config.auto_save_interval),
            shortcut_help_open: false,
            shortcut_help_query: String::new(),
            shortcut_help_focus_requested: false,
            shortcut_help_scroll_to_top: false,
            discovery_return_focus: None,
            discovery_focus_restore: None,
            deferred_discovery_events: Vec::new(),
            deferred_close_started_at: None,
            focus_editor_next: false,
            style_applied: false,
            window_shown_once: false,
            window_checked: false,
            last_refresh_at: Instant::now(),
            list_refresh_sent_at: None,
            list_refresh_pending: false,
            api_refresh: Arc::new(api_refresh::ApiRefresh::default()),
            refreshed_query_generation: None,
            backend_event_poll_until: None,
            query_perf: QueryPerfCounters::default(),
            perf_log_enabled: false,
            frame_samples: VecDeque::with_capacity(PERF_SAMPLE_CAP),
            last_frame_at: None,
            last_perf_log_at: Instant::now(),
            last_interaction_at: None,
            last_virtual_click_at: None,
            last_virtual_click_pos: None,
            last_virtual_click_count: 0,
            paste_as_new_intent: super::PasteAsNewIntent::Idle,
            editor_input_trace_enabled: false,
            highlight_trace_enabled: false,
            nav_probe: None,
            nav_probe_applied_commands: Vec::new(),
        }
    }
}
