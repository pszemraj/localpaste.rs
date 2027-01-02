//! Native egui app skeleton for the LocalPaste rewrite.

mod api_refresh;
mod database_backup;
mod deferred_saves;
mod delete_flow;
mod editor;
mod editor_find;
mod editor_reveal;
mod highlight;
mod highlight_flow;
mod initialization;
mod interaction_helpers;
mod nav_probe;
mod paste_intent;
mod pending_editor;
use self::paste_intent::PasteAsNewIntent;
mod perf_trace;
mod shortcuts;
mod shutdown;
mod state_accessors;
mod state_cache;
mod state_feedback;
mod state_ops;
use self::state_ops::SearchSurface;
mod state_persistence;
mod style;
mod text_coords;
mod ui;
mod util;
mod version_ui;
mod virtual_editor;
mod virtual_indent;
mod virtual_ops;
mod virtual_ops_apply;
mod window_bounds;

use crate::backend::{
    spawn_backend_with_locks_and_owner, BackendHandle, PasteSummary, SidebarCollection,
    DELETE_UNDO_LIMIT,
};
use editor_reveal::{CursorReveal, EditorViewport};
use eframe::egui::{self, text::CCursor, RichText, Stroke, TextStyle};
use egui_extras::syntax_highlighting::CodeTheme;
#[cfg(test)]
use highlight::HighlightWorkerResult;
use highlight::{
    build_virtual_line_segment_job_owned, spawn_highlight_worker, syntect_language_hint,
    syntect_theme_key, HighlightRender, HighlightRequestMeta, HighlightRequestText,
    HighlightWorker, VirtualEditHint,
};
pub(super) use interaction_helpers::{
    drag_autoscroll_delta, is_editor_word_char, last_window_focus, next_virtual_click_count,
    non_focusable_click_sense, paint_virtual_selection_overlay, should_route_sidebar_arrows,
};
use localpaste_core::config::env_flag_enabled;
use localpaste_core::models::paste::{Paste, SearchScope};
use localpaste_core::Config;
use localpaste_server::{AppState, EmbeddedServer, LockOwnerId, PasteLockManager};
use pending_editor::{EditorInputBatch, EditorOpenPhase, EditorOpenTarget, PendingEditorOpen};
use perf_trace::VirtualInputPerfStats;
use shortcuts::{pressed_runtime_shortcuts, RuntimeShortcutAction};
use std::collections::{HashSet, VecDeque};
use std::ops::Range;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};
use style::*;
use tracing::{info, warn};
use ui::sidebar::SidebarRows;
use util::{count_label, display_language_label, paste_list_language_label, word_range_at};
use version_ui::VersionUiState;
use virtual_editor::{
    commands_from_events, RopeBuffer, VirtualEditorHistory, VirtualEditorState, VirtualGalleyCache,
    VirtualGalleyContext, VirtualInputCommand, WrapBoundaryAffinity, WrapLayoutCache,
};
use window_bounds::enforce_window_bounds;

/// Native egui application shell for the rewrite.
///
/// Owns the UI state and communicates with the background worker via channels so
/// the `update` loop never blocks on database I/O.
pub(crate) struct LocalPasteApp {
    backend: BackendHandle,
    all_pastes: Vec<PasteSummary>,
    pastes: SidebarRows,
    selected_id: Option<String>,
    selected_paste: Option<Paste>,
    edit_name: String,
    edit_language: Option<String>,
    edit_language_is_manual: bool,
    edit_tags: String,
    /// Buffer whose Tags field held focus at the last render.
    focused_tags_epoch: Option<u64>,
    metadata_dirty: bool,
    metadata_save_in_flight: bool,
    metadata_save_request: Option<MetadataDraftSnapshot>,
    editor_find: EditorFindState,
    search_query: String,
    search_scope: SearchScope,
    search_sent_scope: SearchScope,
    search_last_input_at: Option<Instant>,
    search_last_sent: String,
    search_error: Option<String>,
    search_focus_requested: bool,
    active_collection: SidebarCollection,
    active_language_filter: Option<String>,
    properties_drawer_open: bool,
    sidebar_expanded: bool,
    command_palette_open: bool,
    command_palette_query: String,
    command_palette_selected: usize,
    command_palette_highlight: Option<(String, ui::command_palette::CommandPaletteAction)>,
    paste_picker_open: bool,
    paste_picker_query: String,
    paste_picker_selected_id: Option<String>,
    /// Reset the picker viewport when rows are available after a selection reset.
    paste_picker_scroll_reset_pending: bool,
    /// Select the retained query once when a new picker session renders.
    paste_picker_select_query: bool,
    paste_picker_scope: SearchScope,
    paste_picker_sent_scope: SearchScope,
    palette_search_results: Vec<PasteSummary>,
    palette_search_last_sent: String,
    palette_search_last_input_at: Option<Instant>,
    palette_search_pending: bool,
    palette_search_error: Option<String>,
    pending_copy_action: Option<PaletteCopyAction>,
    /// Latest detached picker-copy request identity, advanced before each dispatch.
    palette_copy_request_id: u64,
    pending_selection_id: Option<String>,
    /// Session-restored selection whose first load has not replied; a missing reply clears quietly.
    restored_selection_id: Option<String>,
    /// Selection the sidebar last scrolled into view; a different `selected_id` reveals its row once.
    sidebar_revealed_id: Option<String>,
    /// Filters that produced the current `pastes` rows; `None` until rows are first built.
    sidebar_rows_filter: Option<SidebarRowsFilter>,
    /// Rows filter the sidebar last revealed for; a different `sidebar_rows_filter` reveals once.
    sidebar_revealed_filter: Option<SidebarRowsFilter>,
    create_request_id: u64,
    pending_editor_open: Option<PendingEditorOpen>,
    /// Queued selection target that takes over `picker_selection_pin` when its switch applies.
    pending_picker_selection_pin: Option<String>,
    /// Selection kept through list refreshes and search replies that leave it out, such as a
    /// picker result, the paste open across a scope change, a created paste, or one restored at
    /// startup; cleared when the sidebar selection, search query, or filters change.
    picker_selection_pin: Option<String>,
    pending_delete_id: Option<String>,
    selected_delete_transition: Option<SelectedDeleteTransition>,
    clipboard_outgoing: Option<String>,
    active_buffer_epoch: u64,
    virtual_editor_buffer: RopeBuffer,
    virtual_editor_state: VirtualEditorState,
    virtual_editor_history: VirtualEditorHistory,
    /// Recently closed editors, checked against the newly loaded body before reuse.
    closed_histories: VecDeque<(String, String, VirtualEditorHistory)>,
    virtual_layout: WrapLayoutCache,
    virtual_galley_cache: VirtualGalleyCache,
    virtual_line_scratch: String,
    virtual_caret_phase_start: Instant,
    virtual_drag_active: bool,
    /// Modifiers of the primary press accepted by the editor for the current gesture.
    virtual_pointer_press_modifiers: Option<egui::Modifiers>,
    /// Last native modifier change, before discovery defers any events.
    native_modifiers: egui::Modifiers,
    /// A close arrived with editor input that eframe has yet to deliver to a UI pass.
    close_has_native_input: bool,
    virtual_viewport_height: f32,
    virtual_line_height: f32,
    virtual_wrap_width: f32,
    virtual_pending_scroll_offset_y: Option<f32>,
    virtual_cursor_reveal: Option<CursorReveal>,
    virtual_viewport: EditorViewport,
    virtual_paste_applied_this_frame: bool,
    version_history_limit: usize,
    version_ui: VersionUiState,
    highlight_worker: HighlightWorker,
    highlight_pending: Option<HighlightRequestMeta>,
    highlight_render: Option<HighlightRender>,
    highlight_staged: Option<HighlightRender>,
    highlight_staged_invalidation: Option<StagedHighlightInvalidation>,
    highlight_version: u64,
    highlight_edit_hint: Option<VirtualEditHint>,
    /// When the debounce window ends for a highlight request the editor panel is holding back.
    highlight_debounce_wake_at: Option<Instant>,
    last_interaction_at: Option<Instant>,
    last_virtual_click_at: Option<Instant>,
    last_virtual_click_pos: Option<egui::Pos2>,
    last_virtual_click_count: u8,
    paste_as_new_intent: PasteAsNewIntent,
    db_path: String,
    locks: Arc<PasteLockManager>,
    lock_owner_id: LockOwnerId,
    server: Option<EmbeddedServer>,
    status: Option<StatusMessage>,
    toasts: VecDeque<ToastMessage>,
    pending_undo_restore_tokens: HashSet<String>,
    export_result_rx: Option<mpsc::Receiver<ExportCompletion>>,
    backup_pending: bool,
    save_status: SaveStatus,
    last_edit_at: Option<Instant>,
    metadata_edit_at: Option<Instant>,
    metadata_save_generation: u64,
    save_failed: bool,
    /// Buffer epoch bound to a destructive action awaiting a pointer confirmation.
    confirmation: Option<(u64, DraftAction)>,
    resume_editor_epoch: Option<u64>,
    save_in_flight: bool,
    save_request_revision: Option<u64>,
    /// Latest manual Save awaiting an earlier write to this editor.
    queued_save: Option<DraftWrite>,
    /// Insertions accepted for an editor whose target could not be opened.
    backend_recovery_text: String,
    /// Whether the user has requested a clipboard copy of the recovered text.
    backend_recovery_copied: bool,
    autosave_delay: Duration,
    shortcut_help_open: bool,
    shortcut_help_query: String,
    shortcut_help_focus_requested: bool,
    /// Set when help opens so its first rendered frame shows the list from the top.
    shortcut_help_scroll_to_top: bool,
    discovery_return_focus: Option<egui::Id>,
    /// Input a dismissed discovery surface returns focus to, with the pass that
    /// recorded it; the input claims it while rendering (`claim_discovery_focus`).
    discovery_focus_restore: Option<(egui::Id, u64)>,
    /// Native events waiting for the discovery focus boundary's next rendered frame.
    deferred_discovery_events: Vec<egui::Event>,
    /// Start of a native close postponed while accepted input reaches its owner.
    deferred_close_started_at: Option<Instant>,
    focus_editor_next: bool,
    style_applied: bool,
    window_shown_once: bool,
    window_checked: bool,
    last_refresh_at: Instant,
    list_refresh_sent_at: Option<Instant>,
    list_refresh_pending: bool,
    api_refresh: Arc<api_refresh::ApiRefresh>,
    refreshed_query_generation: Option<u64>,
    backend_event_poll_until: Option<Instant>,
    query_perf: QueryPerfCounters,
    perf_log_enabled: bool,
    frame_samples: VecDeque<f32>,
    last_frame_at: Option<Instant>,
    last_perf_log_at: Instant,
    editor_input_trace_enabled: bool,
    highlight_trace_enabled: bool,
    nav_probe: Option<nav_probe::NavProbe>,
    nav_probe_applied_commands: Vec<String>,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum DraftAction {
    Delete,
    Discard,
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum SaveStatus {
    Saved,
    Dirty,
    Saving,
}

/// Search and filter state that produced the sidebar rows on screen.
///
/// Recorded only when rows are rebuilt for it, so a change becomes visible
/// once the new rows exist (after the reply, for a search) and never while
/// the previous rows are still shown. Refreshes, saves, and renames record an
/// equal value, which lets the sidebar tell them apart from filter changes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SidebarRowsFilter {
    /// Trimmed search query; empty for the unsearched list.
    query: String,
    /// Fields the query searches.
    scope: SearchScope,
    /// Active smart filter.
    collection: SidebarCollection,
    /// Canonical language filter, if any.
    language: Option<String>,
}
#[derive(Clone, Debug)]
struct StagedHighlightInvalidation {
    base_revision: u64,
    base_text_len: usize,
    line_ranges: Vec<Range<usize>>,
}
#[derive(Debug, Clone)]
enum PaletteCopyAction {
    Raw(String),
    Fenced(String),
}

/// Selected-paste delete ownership retained through its replacement load.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SelectedDeleteTransition {
    deleted_id: String,
    replacement_id: Option<String>,
}

// GUI-owned writes refresh immediately through backend events. This fallback is
// only for out-of-process writers sharing `DB_PATH`, so keep it low-frequency
// until worker-driven external invalidation replaces polling.
const EXTERNAL_REFRESH_INTERVAL: Duration = Duration::from_secs(30);
// Returning to the window also refreshes, since that is when writes made from
// the CLI or another process are most likely; the debounce absorbs focus flapping.
const FOCUS_REFRESH_DEBOUNCE: Duration = Duration::from_secs(2);
const BACKEND_EVENT_POLL_INTERVAL: Duration = Duration::from_millis(100);
const BACKEND_EVENT_POLL_WINDOW: Duration = Duration::from_secs(5);
const STATUS_TTL: Duration = Duration::from_secs(5);
const TOAST_TTL: Duration = Duration::from_secs(4);
const UNDO_DELETE_TOAST_TTL: Duration = Duration::from_secs(8);
const TOAST_LIMIT: usize = 4;
#[doc = "Default initial window size for native GUI startup."]
pub(crate) const DEFAULT_WINDOW_SIZE: [f32; 2] = [1100.0, 720.0];
#[doc = "Minimum enforced window size to keep sidebar/editor controls usable."]
pub(crate) const MIN_WINDOW_SIZE: [f32; 2] = [900.0, 600.0];
#[doc = "Maximum enforced native window size in logical points."]
pub(crate) const MAX_WINDOW_SIZE: [f32; 2] = [7680.0, 4320.0];
const HIGHLIGHT_PLAIN_THRESHOLD: usize = 256 * 1024;
const SEARCH_DEBOUNCE: Duration = Duration::from_millis(150);
const PALETTE_SEARCH_LIMIT: usize = 40;
#[doc = "Per-line render cap used by preview/virtual editor galleys."]
pub(crate) const MAX_RENDER_CHARS_PER_LINE: usize = 10_000;
const HIGHLIGHT_DEBOUNCE_MEDIUM: Duration = Duration::from_millis(35);
const HIGHLIGHT_DEBOUNCE_LARGE: Duration = Duration::from_millis(50);
const HIGHLIGHT_DEBOUNCE_TINY: Duration = Duration::from_millis(15);
const HIGHLIGHT_DEBOUNCE_LARGE_BYTES: usize = 64 * 1024;
const HIGHLIGHT_TINY_EDIT_MAX_CHARS: usize = 4;
const HIGHLIGHT_APPLY_IDLE: Duration = Duration::from_millis(200);
/// Parser-state bytes the highlight worker may retain per text byte, and at least the
/// floor; a pass that would retain more is returned uncached (`highlight/worker.rs`).
const HIGHLIGHT_STATE_BYTES_PER_TEXT_BYTE: usize = 128;
const HIGHLIGHT_STATE_BUDGET_FLOOR: usize = 2 * 1024 * 1024;
const EDITOR_DOUBLE_CLICK_WINDOW: Duration = Duration::from_millis(300);
const EDITOR_DOUBLE_CLICK_DISTANCE: f32 = 8.0;
const DRAG_AUTOSCROLL_EDGE_DISTANCE: f32 = 24.0;
const DRAG_AUTOSCROLL_MIN_LINES_PER_FRAME: f32 = 0.5;
const DRAG_AUTOSCROLL_MAX_LINES_PER_FRAME: f32 = 2.5;
const CARET_BLINK_INTERVAL: Duration = Duration::from_millis(530);
const SHUTDOWN_SAVE_FLUSH_TIMEOUT: Duration = Duration::from_secs(2);
const VIRTUAL_EDITOR_ID: &str = "virtual_editor_input";
const SEARCH_INPUT_ID: &str = "sidebar_search_input";
const EDITOR_FIND_INPUT_ID: &str = "editor_find_input";
const TITLE_INPUT_ID: &str = "editor_title_input";
const PASTE_PICKER_INPUT_ID: &str = "paste_picker_query_input";
const COMMAND_PALETTE_INPUT_ID: &str = "command_palette_query_input";
const PROPERTIES_NAME_INPUT_ID: &str = "properties_name_input";
const PROPERTIES_TAGS_INPUT_ID: &str = "properties_tags_input";
const DIFF_QUERY_INPUT_ID: &str = "diff_query_input";
const NAV_PROBE_PASTE_ID: &str = "__nav_probe__";
const STORAGE_SELECTED_ID_KEY: &str = "localpaste.selected_id";
const STORAGE_ACTIVE_COLLECTION_KEY: &str = "localpaste.active_collection";
const STORAGE_ACTIVE_LANGUAGE_KEY: &str = "localpaste.active_language_filter";
const PERF_LOG_INTERVAL: Duration = Duration::from_secs(2);
const PERF_SAMPLE_CAP: usize = 240;
const PASTE_AS_NEW_CLIPBOARD_WAIT_TIMEOUT: Duration = Duration::from_secs(2);

struct StatusMessage {
    text: String,
    /// Failure or warning text, also raised as a toast; routine messages are `false`.
    alert: bool,
    expires_at: Instant,
}

struct ToastMessage {
    text: String,
    /// Warnings start their timer on first display. Undo follows the backend deadline.
    expires_at: Option<Instant>,
    action: Option<ToastAction>,
}

#[derive(Debug, Default, Clone)]
struct EditorFindState {
    open: bool,
    query: String,
    matches: Vec<Range<usize>>,
    active_match: Option<usize>,
    case_sensitive: bool,
    focus_requested: bool,
    last_buffer_epoch: Option<u64>,
    last_buffer_revision: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ToastAction {
    UndoDelete { undo_token: String },
}

struct ExportCompletion {
    paste_id: String,
    path: String,
    result: Result<(), String>,
}

/// A Save captures its command and the exact fields its reply can acknowledge.
struct DraftWrite {
    epoch: u64,
    command: crate::backend::CoreCmd,
    revision: Option<u64>,
    metadata: Option<MetadataDraftSnapshot>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct MetadataDraftSnapshot {
    /// A failed partial write may disarm this timer, but never a later edit's.
    edit_at: Option<Instant>,
    /// One content reply also acknowledges this metadata patch.
    includes_body: bool,
    name: String,
    language: Option<String>,
    language_is_manual: bool,
    tags_csv: String,
}

#[derive(Default, Debug, Clone, Copy)]
struct VirtualApplyResult {
    changed: bool,
    copied: bool,
    cut: bool,
    pasted: bool,
    cursor_moved: bool,
}

#[derive(Default, Debug, Clone)]
struct QueryPerfCounters {
    list_requests_sent: u64,
    list_results_applied: u64,
    list_last_roundtrip_ms: Option<f32>,
    search_requests_sent: u64,
    search_results_applied: u64,
    search_stale_drops: u64,
    search_skipped_cached: u64,
    search_skipped_debounce: u64,
    search_last_roundtrip_ms: Option<f32>,
    search_last_sent_at: Option<Instant>,
}

struct InputTraceFrame<'a> {
    focus_active_pre: bool,
    focus_active_post: bool,
    egui_focus_pre: bool,
    egui_focus_post: bool,
    copy_ready_post: bool,
    selection_chars: usize,
    commands: &'a [VirtualInputCommand],
    apply_result: VirtualApplyResult,
}

impl LocalPasteApp {
    fn acquire_paste_lock(&self, id: &str) -> bool {
        match self.locks.acquire(id, &self.lock_owner_id) {
            Ok(()) => true,
            Err(err) => {
                warn!(
                    "failed to acquire paste lock '{}' for GUI owner: {}",
                    id, err
                );
                false
            }
        }
    }

    fn release_paste_lock(&mut self, id: &str, notify_on_failure: bool) {
        if id == NAV_PROBE_PASTE_ID && self.nav_probe.is_some() {
            return;
        }
        if let Err(err) = self.locks.release(id, &self.lock_owner_id) {
            warn!(
                "failed to release paste lock '{}' for GUI owner: {}",
                id, err
            );
            if notify_on_failure {
                self.notify(
                    "Lock release failed; restart app if edits remain blocked.",
                    None,
                );
            }
        }
    }

    fn nav_probe_seed_active(&self) -> bool {
        self.nav_probe.is_some() && self.selected_id.as_deref() == Some(NAV_PROBE_PASTE_ID)
    }
}

impl eframe::App for LocalPasteApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        // eframe retains the whole batch on logic-only frames. Splitting it
        // here would prepend the deferred suffix to the unrendered prefix
        // next time. Inspect only the close risk until a UI can consume it.
        self.close_has_native_input =
            input.viewport().close_requested() && self.has_editor_input(ctx, &input.events);
        if input.viewport().visible() == Some(false) {
            return;
        }
        if let Some(probe) = self.nav_probe.as_mut() {
            probe.capture_native_pastes(&input.events);
        }
        Self::stage_native_paste_shortcuts(input, &mut self.native_modifiers);
        self.stage_discovery_input(ctx, input);
        // Staging can move a payload ahead of its shortcut marker on replay.
        self.resolve_native_paste_intent(&mut input.events);
        self.stage_pending_append(ctx, &mut input.events);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        self.save_gui_storage(storage);
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Hidden windows run logic without a UI pass in eframe 0.36. Fonts and
        // theme are already configured by the creation callback.
        if !self.window_shown_once {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            self.window_shown_once = true;
        }
        self.poll_background_work(ctx);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.close_has_native_input = false;
        let ctx = &ui.ctx().clone();
        self.ensure_style(ctx);
        ui.set_style(ctx.global_style());
        if ctx.current_pass_index() > 0 {
            // Repeated sizing/discard passes redraw the same native slice;
            // its keyboard actions and edits have already been applied.
            ctx.input_mut(|input| input.events.clear());
        }
        self.track_frame_metrics();
        self.virtual_paste_applied_this_frame = false;
        self.nav_probe_begin_frame(ctx);
        let min_size = egui::vec2(MIN_WINDOW_SIZE[0], MIN_WINDOW_SIZE[1]);
        let max_size = egui::vec2(MAX_WINDOW_SIZE[0], MAX_WINDOW_SIZE[1]);
        enforce_window_bounds(ctx, _frame, &mut self.window_checked, min_size, max_size);

        self.resume_deactivated_editor(ctx);
        self.replay_pending_editor_input(ctx);

        self.flush_clipboard_output(ctx);
        // Exclude older queued writes; native TextEdit and selectable labels copy
        // during/after rendering. A later request in this pass remains the newest intent.
        self.observe_native_clipboard(ctx);

        let focus_id = egui::Id::new(VIRTUAL_EDITOR_ID);
        let egui_focus_pre = ctx.memory(|m| m.has_focus(focus_id));
        let has_virtual_selection_pre = self.virtual_editor_state.selection_range().is_some();
        let virtual_editor_focus_active_pre =
            egui_focus_pre || self.virtual_editor_state.has_focus || self.focus_editor_next;
        let version_overlay_open = self.version_overlay_open();
        let editor_shortcuts_blocked_pre = self.editor_shortcuts_blocked();
        let mutation_shortcut_blocked = self.mutation_shortcut_block_reason();
        let wants_keyboard_input_before = ctx.egui_wants_keyboard_input();
        // An open combo list or menu owns bare keys, though no widget has focus.
        let popup_open_pre = egui::Popup::is_any_open(ctx);
        let mut copy_virtual_unfocused = false;
        let mut request_virtual_paste = false;
        let mut plain_paste_shortcut_pressed = false;
        let mut delete_selected_shortcut_pressed = false;
        let mut pasted_text: Option<String> = None;
        let mut sidebar_direction: i32 = 0;
        // Actions may change egui focus, so dispatch after releasing the input lock.
        let runtime_actions =
            ctx.input(|input| pressed_runtime_shortcuts(input).collect::<Vec<_>>());
        // Staging isolates a dismissal from input on either side, so its
        // original owner finishes before focus returns for the next slice.
        let runtime_events = ctx.input(|input| input.events.clone());
        for event in &runtime_events {
            if self.dismiss_discovery_on_escape(ctx, event) {
                break;
            }
        }
        let mut request_paste_as_new = false;
        let mut save_requested = false;
        let mut paste_into_editor_pressed = false;
        // TextEdit treats Ctrl+K (including Shift) as delete-to-paragraph-end.
        // Consume the shifted chord first: egui's plain pattern accepts extra Shift.
        ctx.input_mut(|input| {
            input.consume_key(
                egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
                egui::Key::K,
            );
            input.consume_key(egui::Modifiers::COMMAND, egui::Key::K);
        });
        for action in runtime_actions {
            if self.selected_delete_transition_active()
                && matches!(
                    action,
                    RuntimeShortcutAction::ToggleCommandPalette
                        | RuntimeShortcutAction::ToggleCommandPaletteLegacy
                        | RuntimeShortcutAction::TogglePastePicker
                        | RuntimeShortcutAction::ToggleShortcutHelp
                )
            {
                self.set_selected_delete_transition_blocked_status();
                continue;
            }
            if self.keyboard_overlay_open()
                && !self.version_overlay_open()
                && matches!(
                    action,
                    RuntimeShortcutAction::NewPaste
                        | RuntimeShortcutAction::PasteIntoEditor
                        | RuntimeShortcutAction::Save
                        | RuntimeShortcutAction::DeleteSelected
                        | RuntimeShortcutAction::ToggleProperties
                        | RuntimeShortcutAction::FocusSearch
                )
            {
                continue;
            }
            if self.version_overlay_open()
                && matches!(
                    action,
                    RuntimeShortcutAction::ToggleProperties | RuntimeShortcutAction::FocusSearch
                )
            {
                continue;
            }
            match action {
                RuntimeShortcutAction::NewPaste => {
                    if mutation_shortcut_blocked.is_some() {
                        self.set_mutation_shortcut_blocked_status();
                    } else {
                        self.create_new_paste();
                    }
                }
                RuntimeShortcutAction::Save => save_requested = true,
                RuntimeShortcutAction::DeleteSelected => {
                    delete_selected_shortcut_pressed = true;
                }
                RuntimeShortcutAction::FocusSearch => {
                    self.search_focus_requested = true;
                }
                RuntimeShortcutAction::ToggleCommandPalette
                | RuntimeShortcutAction::ToggleCommandPaletteLegacy => {
                    if self.command_palette_open {
                        self.command_palette_open = false;
                        self.restore_discovery_focus(ctx);
                    } else if !self.version_overlay_open() {
                        self.remember_discovery_focus(ctx);
                        self.command_palette_open = true;
                        self.command_palette_query.clear();
                        self.command_palette_selected = 0;
                        self.command_palette_highlight = None;
                        self.close_paste_picker();
                        self.shortcut_help_open = false;
                        self.focus_discovery_input(ctx);
                    }
                }
                RuntimeShortcutAction::TogglePastePicker => {
                    if self.paste_picker_open {
                        self.close_paste_picker();
                        self.restore_discovery_focus(ctx);
                    } else if !self.version_overlay_open() {
                        self.remember_discovery_focus(ctx);
                        self.open_paste_picker();
                        self.focus_discovery_input(ctx);
                    }
                }
                RuntimeShortcutAction::ToggleProperties => {
                    self.properties_drawer_open = !self.properties_drawer_open;
                }
                RuntimeShortcutAction::PlainPaste => {
                    let other_input_owns_paste =
                        wants_keyboard_input_before && !virtual_editor_focus_active_pre;
                    if mutation_shortcut_blocked.is_some() && !other_input_owns_paste {
                        self.set_mutation_shortcut_blocked_status();
                    } else {
                        plain_paste_shortcut_pressed = true;
                    }
                }
                RuntimeShortcutAction::PasteIntoEditor => {
                    // A focused editor receives the native paste at its caret.
                    // Elsewhere the payload is appended to the open paste below.
                    // Read ownership live: a same-frame dismissal may return focus.
                    if self.editor_shortcuts_blocked() {
                        if mutation_shortcut_blocked.is_some() {
                            self.set_mutation_shortcut_blocked_status();
                        }
                    } else if !self.editor_owns_paste(ctx) {
                        paste_into_editor_pressed = true;
                    }
                }
                RuntimeShortcutAction::ToggleShortcutHelp => {
                    if self.shortcut_help_open {
                        self.close_shortcut_help(ctx);
                    } else {
                        self.open_shortcut_help(ctx);
                    }
                }
            }
        }
        ctx.input(|input| {
            if !input.events.is_empty() || input.pointer.any_down() {
                self.last_interaction_at = Some(Instant::now());
            }
            // These fallback shortcuts bypass the primary event-to-command path, so they
            // must honor the same modal/restore fence as the main virtual-editor extractor.
            if input.events.iter().any(|event| {
                matches!(event, egui::Event::Copy)
                    || matches!(event, egui::Event::Key {
                key: egui::Key::C, pressed: true, modifiers, ..
            } if modifiers.command)
            }) && !editor_shortcuts_blocked_pre
                && !virtual_editor_focus_active_pre
                && has_virtual_selection_pre
                && !wants_keyboard_input_before
            {
                copy_virtual_unfocused = true;
            }
            if !paste_into_editor_pressed {
                for event in &input.events {
                    if let egui::Event::Paste(text) = event {
                        Self::merge_pasted_text(&mut pasted_text, text.as_str());
                    }
                }
            }
            for event in &input.events {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                {
                    if should_route_sidebar_arrows(
                        wants_keyboard_input_before,
                        *modifiers,
                        !self.pastes.is_empty(),
                        virtual_editor_focus_active_pre,
                        self.command_palette_open || self.paste_picker_open,
                        version_overlay_open || popup_open_pre,
                        self.shortcut_help_open,
                    ) {
                        match key {
                            egui::Key::ArrowDown => sidebar_direction = 1,
                            egui::Key::ArrowUp => sidebar_direction = -1,
                            _ => {}
                        }
                    }
                }
            }
        });
        if paste_into_editor_pressed {
            // The payloads belong to the open paste. Preserve every one in press order.
            let texts = ctx.input_mut(|input| Self::take_paste_payloads(&mut input.events));
            self.paste_into_editor(ctx, texts);
        }
        if matches!(self.paste_as_new_intent, PasteAsNewIntent::Requested(_)) {
            // The explicit payload was captured above. It belongs to the new
            // paste, so metadata/search TextEdits must not also insert it.
            ctx.input_mut(|input| {
                input
                    .events
                    .retain(|event| !matches!(event, egui::Event::Paste(_)));
            });
        }
        if copy_virtual_unfocused && !ctx.egui_wants_keyboard_input() {
            if let Some(selection) = self.virtual_selected_text() {
                self.queue_clipboard_text(selection);
                self.flush_clipboard_output(ctx);
            }
        }

        if self.highlight_staged.is_some() {
            self.maybe_apply_staged_highlight(Instant::now());
        }

        self.render_top_bar(ui);
        self.render_status_bar(ui);
        self.render_sidebar(ui);
        self.render_properties_drawer(ui);
        self.render_editor_panel(ui);
        self.render_command_palette(ctx);
        self.render_paste_picker(ctx);
        self.render_shortcut_help(ctx);
        self.expire_discovery_focus(ctx);

        let virtual_editor_focus_post =
            ctx.memory(|m| m.has_focus(focus_id)) || self.virtual_editor_state.has_focus;
        let editor_focus_for_plain_paste_post = virtual_editor_focus_post;
        let editor_focus_post = virtual_editor_focus_post;
        let wants_keyboard_input_after = ctx.egui_wants_keyboard_input();
        if sidebar_direction != 0 && !virtual_editor_focus_post && !wants_keyboard_input_after {
            if let Some(next_id) = self.sidebar_arrow_target_id(sidebar_direction) {
                self.select_paste(next_id);
            }
        }
        if delete_selected_shortcut_pressed
            && !popup_open_pre
            && !virtual_editor_focus_active_pre
            && !wants_keyboard_input_before
            && self.should_route_delete_selected_shortcut(Self::keyboard_focus_state(
                virtual_editor_focus_post,
                wants_keyboard_input_after,
            ))
        {
            self.request_selected_delete();
        }
        let keyboard_focus_state = Self::keyboard_focus_state(
            editor_focus_for_plain_paste_post,
            wants_keyboard_input_after,
        );
        let (plain_request_virtual, plain_request_new) = self.resolve_plain_paste_shortcut_request(
            plain_paste_shortcut_pressed,
            keyboard_focus_state,
            self.virtual_paste_applied_this_frame,
        );
        request_virtual_paste |= plain_request_virtual;
        request_paste_as_new |= plain_request_new;
        if request_virtual_paste {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
        }
        if self.should_request_viewport_paste_for_new(request_paste_as_new, pasted_text.as_deref())
        {
            self.request_paste_as_new(ctx);
        }
        let paste_as_new_consumed = self.maybe_consume_explicit_paste_as_new(&mut pasted_text);
        let _implicit_clipboard_created = self.maybe_route_implicit_global_clipboard_create(
            pasted_text,
            editor_focus_post,
            ctx.egui_wants_keyboard_input(),
            false,
        );
        let _ = paste_as_new_consumed;

        // Finish edits received before native deactivation in their current owner.
        self.blur_deactivated_editor(ctx);

        // Save includes earlier edits replayed into this frame.
        if save_requested {
            self.save_current_draft();
        }
        self.render_toasts(ui);
        self.maybe_dispatch_search(SearchSurface::Picker);
        self.maybe_dispatch_search(SearchSurface::Sidebar);
        self.maybe_autosave_draft(ctx);
        // Saturates if the stamp is ahead of the clock instead of panicking.
        let since_refresh = Instant::now().saturating_duration_since(self.last_refresh_at);
        let regained_focus = last_window_focus(ctx) == Some(true);
        if (since_refresh >= EXTERNAL_REFRESH_INTERVAL
            || (regained_focus && since_refresh >= FOCUS_REFRESH_DEBOUNCE))
            && !self.nav_probe_seed_active()
        {
            self.request_refresh();
        }
        // Wake when the next refresh falls due, counted from the last one. A due
        // refresh that was not sent (probe seed, closed backend) retries after a
        // full interval rather than requesting back-to-back frames.
        let mut refresh_due_in = EXTERNAL_REFRESH_INTERVAL
            .saturating_sub(Instant::now().saturating_duration_since(self.last_refresh_at));
        if refresh_due_in.is_zero() {
            refresh_due_in = EXTERNAL_REFRESH_INTERVAL;
        }
        let mut repaint_after = refresh_due_in;
        if let Some(until) = self.search_repaint_after(Instant::now()) {
            repaint_after = repaint_after.min(until);
        }
        if let Some(status) = &self.status {
            let until = status.expires_at.saturating_duration_since(Instant::now());
            repaint_after = repaint_after.min(until);
        }
        if let Some(expires_at) = self.next_toast_expiration() {
            let until = expires_at.saturating_duration_since(Instant::now());
            repaint_after = repaint_after.min(until);
        }
        if let Some(until) = self.backend_event_poll_repaint_after(Instant::now()) {
            repaint_after = repaint_after.min(until);
        }
        if let Some(until) = self.highlight_repaint_after(Instant::now()) {
            repaint_after = repaint_after.min(until);
        }
        if ctx.memory(|m| m.has_focus(focus_id)) || self.virtual_editor_state.has_focus {
            let elapsed = Instant::now().saturating_duration_since(self.virtual_caret_phase_start);
            let interval_ms = CARET_BLINK_INTERVAL.as_millis().max(1);
            let remainder_ms = interval_ms - (elapsed.as_millis() % interval_ms);
            let until = Duration::from_millis(remainder_ms as u64).max(Duration::from_millis(1));
            repaint_after = repaint_after.min(until);
        }
        ctx.request_repaint_after(repaint_after);
        if !self.deferred_discovery_events.is_empty() && self.pending_editor_open.is_none() {
            ctx.request_repaint();
        }
        self.finish_deferred_close(ctx);
        self.nav_probe_write_frame(ctx);
    }

    fn on_exit(&mut self) {
        self.flush_pending_saves_for_shutdown();
    }
}

#[cfg(test)]
mod tests;
