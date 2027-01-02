//! Retain and replay input while ownership moves to a new editor.

use super::ui::shortcut_help::{discovery_escape, opens_input_owner, SHORTCUT_HELP_QUERY_ID};
use super::*;

/// The editor target and its initial caret placement after loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EditorOpenTarget {
    /// Keep the initial clipboard payload until the worker acknowledges it.
    Creating {
        request_id: u64,
        content: String,
    },
    /// Retry creates an empty destination before replaying the rejected body.
    FailedCreation,
    Created(String),
    /// Start the first clipboard payload on a new last line.
    Append(String),
    Picker {
        id: String,
        query: String,
        scope: SearchScope,
        case_sensitive: bool,
    },
}

/// One input slice, preserving clipboard deduplication and the point where Save runs.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum EditorInputBatch {
    Native(Vec<egui::Event>),
    Append(Vec<egui::Event>),
}

/// Ordered editor input follows the accepted target through any outgoing saves.
#[derive(Debug, Clone)]
pub(super) struct PendingEditorOpen {
    pub(super) target: EditorOpenTarget,
    pub(super) input_batches: VecDeque<EditorInputBatch>,
    /// Only the initial Shift+Paste slice can still own the raw deferred suffix.
    append_tail_pending: bool,
    /// A later focus change must not be mistaken for fresh repair input.
    after_replay: Vec<egui::Event>,
    pub(super) phase: EditorOpenPhase,
}

/// Input belongs to the target unless the user returns to the outgoing draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditorOpenPhase {
    Opening,
    /// A failed outgoing save needs repair before changing pastes.
    SaveFailed,
    /// Creation, lock or load failed. Edits still belong to the intended paste.
    TargetUnavailable,
    /// Interaction with the outgoing draft keeps subsequent retries on it.
    Repairing,
    /// Only this loaded editor epoch may consume the queued input.
    Ready(u64),
}

impl PendingEditorOpen {
    /// # Returns
    /// Whether the editor or a later widget still needs a replay pass.
    pub(super) fn needs_replay(&self) -> bool {
        !self.input_batches.is_empty() || !self.after_replay.is_empty()
    }

    /// Release a sidebar search click before handling fresh repair input.
    /// Other focus changes such as New must still wait for the original editor.
    ///
    /// # Arguments
    /// - `events`: Newer input that must follow the deferred events.
    pub(super) fn resume_search_during_repair(&mut self, events: &mut Vec<egui::Event>) {
        // Only the stationary search field's press survives retain_editor_slice.
        if matches!(
            self.after_replay.first(),
            Some(egui::Event::PointerButton { pressed: true, .. })
        ) {
            self.resume_following_input(events);
        }
    }

    /// Return a subsequent focus change and its typing to the next widget.
    fn resume_following_input(&mut self, events: &mut Vec<egui::Event>) {
        if !self.after_replay.is_empty() {
            self.after_replay.append(events);
            *events = std::mem::take(&mut self.after_replay);
        }
    }

    /// # Returns
    /// Whether this editor is waiting for the specified creation reply.
    pub(super) fn awaits_creation(&self, id: u64) -> bool {
        matches!(self.target, EditorOpenTarget::Creating { request_id, .. } if request_id == id)
    }

    /// # Returns
    /// Whether a failed prerequisite needs a deliberate retry before selection can change.
    pub(super) fn waiting_for_retry(&self) -> bool {
        matches!(
            self.phase,
            EditorOpenPhase::SaveFailed
                | EditorOpenPhase::TargetUnavailable
                | EditorOpenPhase::Repairing
        )
    }

    /// Creates an editor open with any input already accepted for its target.
    ///
    /// # Arguments
    /// - `target`: Paste or creation request that owns the editor input.
    /// - `input_events`: Initial slice, or an empty vector when no input has been accepted.
    ///
    /// # Returns
    /// The pending editor open before its target is ready for replay.
    pub(super) fn new(target: EditorOpenTarget, input_events: Vec<egui::Event>) -> Self {
        let mut input_batches = VecDeque::new();
        if !input_events.is_empty() {
            let batch = if matches!(target, EditorOpenTarget::Append(_)) {
                EditorInputBatch::Append(input_events)
            } else {
                EditorInputBatch::Native(input_events)
            };
            input_batches.push_back(batch);
        }
        Self {
            append_tail_pending: matches!(target, EditorOpenTarget::Append(_)),
            target,
            input_batches,
            after_replay: Vec::new(),
            phase: EditorOpenPhase::Opening,
        }
    }

    /// Identifies the intended editor.
    ///
    /// # Returns
    /// The paste id once the backend has assigned it.
    pub(super) fn id(&self) -> Option<&str> {
        match &self.target {
            EditorOpenTarget::Creating { .. } | EditorOpenTarget::FailedCreation => None,
            EditorOpenTarget::Created(id)
            | EditorOpenTarget::Append(id)
            | EditorOpenTarget::Picker { id, .. } => Some(id),
        }
    }
}

/// Which interaction an event represents while the target is unavailable.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingInput {
    Insert,
    Save,
    Edit,
    Navigation,
    ChangeFocus,
    NewPaste,
    PointerElsewhere,
    Cancel,
    Other,
}

impl PendingInput {
    /// Stop before input that can change which widget receives the next edit.
    fn ends_editor_input(self) -> bool {
        matches!(
            self,
            Self::Cancel | Self::ChangeFocus | Self::NewPaste | Self::PointerElsewhere
        )
    }

    /// Classify once for both the normal load and failed-save paths.
    fn from_event(ctx: Option<&egui::Context>, event: &egui::Event) -> Self {
        if discovery_escape(event) {
            return Self::Cancel;
        }
        match shortcuts::runtime_shortcut_action(event) {
            Some(RuntimeShortcutAction::PlainPaste | RuntimeShortcutAction::PasteIntoEditor) => {
                Self::Insert
            }
            Some(RuntimeShortcutAction::Save) => Self::Save,
            // Properties does not take keyboard focus or cancel a pending load.
            Some(RuntimeShortcutAction::ToggleProperties) => Self::Other,
            Some(RuntimeShortcutAction::NewPaste) => Self::NewPaste,
            // Cmd+Backspace deletes to the line start in an editor.
            Some(RuntimeShortcutAction::DeleteSelected) => Self::Edit,
            Some(_) => Self::ChangeFocus,
            None => match event {
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    ..
                } if ctx.is_some_and(|ctx| targets_draft_input(ctx, *pos)) => Self::ChangeFocus,
                egui::Event::PointerButton { pressed: true, .. } => Self::PointerElsewhere,
                // These can be large. Classify them without copying the payload.
                egui::Event::Text(_) | egui::Event::Paste(_) => Self::Insert,
                _ => match commands_from_events(std::slice::from_ref(event), true).first() {
                    Some(
                        VirtualInputCommand::InsertNewline
                        | VirtualInputCommand::InsertTab
                        | VirtualInputCommand::ImePreedit(_)
                        | VirtualInputCommand::ImeCommit(_)
                        | VirtualInputCommand::ImeDeleteSurrounding { .. },
                    ) => Self::Insert,
                    Some(
                        VirtualInputCommand::Backspace { .. }
                        | VirtualInputCommand::DeleteForward { .. }
                        | VirtualInputCommand::DeleteToLineStart
                        | VirtualInputCommand::DeleteToLineEnd
                        | VirtualInputCommand::Unindent
                        | VirtualInputCommand::Cut
                        | VirtualInputCommand::Undo
                        | VirtualInputCommand::Redo,
                    ) => Self::Edit,
                    Some(_) => Self::Navigation,
                    None => Self::Other,
                },
            },
        }
    }
}

/// The title and Properties fields edit the saved draft through egui TextEdit.
const METADATA_FIELDS: [&str; 3] = [
    TITLE_INPUT_ID,
    PROPERTIES_NAME_INPUT_ID,
    PROPERTIES_TAGS_INPUT_ID,
];

/// Check before egui clears focus on Escape.
fn field_owns_escape(ctx: &egui::Context) -> bool {
    ctx.memory(|memory| {
        METADATA_FIELDS
            .into_iter()
            .chain([EDITOR_FIND_INPUT_ID])
            .any(|id| memory.has_focus(egui::Id::new(id)))
    })
}

/// Finish earlier typing before a click or dismissal transfers focus. Render
/// the control before classifying later input, even if its action is refused.
///
/// # Arguments
/// - `ctx`: Focus and popup state from the previous frame.
/// - `events`: Deferred and fresh native events in arrival order.
/// - `discovery_open`: Whether a palette, picker or help query owns Escape.
///
/// # Returns
/// The number of events to process now, or `None` to keep the batch together.
pub(super) fn repair_control_boundary<'a>(
    ctx: &egui::Context,
    events: impl Iterator<Item = &'a egui::Event>,
    discovery_open: bool,
) -> Option<usize> {
    let popup_open = egui::Popup::is_any_open(ctx);
    let mut has_input = false;
    let mut pressed_control = false;
    for (index, event) in events.enumerate() {
        // A shortcut changes who owns a later Save or Escape. The general
        // discovery pass only runs after we have retained pending edits.
        if opens_input_owner(event) {
            return Some(if has_input || pressed_control {
                index
            } else {
                index + 1
            });
        }
        match event {
            egui::Event::PointerButton {
                button: egui::PointerButton::Primary,
                pressed,
                ..
            } => {
                if has_input {
                    return Some(index);
                }
                if !pressed {
                    return Some(index + 1);
                }
                pressed_control = true;
            }
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if modifiers.is_none()
                && match key {
                    egui::Key::Escape => discovery_open || popup_open || field_owns_escape(ctx),
                    egui::Key::Enter => popup_open,
                    _ => false,
                } =>
            {
                return Some(if has_input { index } else { index + 1 })
            }
            egui::Event::Text(_)
            | egui::Event::Ime(_)
            | egui::Event::Key { pressed: true, .. }
            | egui::Event::Copy
            | egui::Event::Cut
            | egui::Event::Paste(_) => has_input = true,
            _ => {}
        }
        if pressed_control && has_input {
            // A field can claim focus on press, before the release arrives.
            return Some(index);
        }
    }
    None
}

/// A click can claim typing for the outgoing UI through the body or a text field.
fn targets_draft_input(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    [VIRTUAL_EDITOR_ID, SEARCH_INPUT_ID, EDITOR_FIND_INPUT_ID]
        .into_iter()
        .chain(METADATA_FIELDS)
        .any(|id| input_hit(ctx, pos, id))
}

/// Identify a press on a TextEdit before egui updates its caret.
/// # Arguments
/// - `ctx`: Context with the previous frame's widget responses.
/// - `pos`: Position of the primary press.
/// # Returns
/// Whether the press targets an enabled text field in the foreground layer.
pub(super) fn targets_text_edit(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    [
        SEARCH_INPUT_ID,
        EDITOR_FIND_INPUT_ID,
        COMMAND_PALETTE_INPUT_ID,
        PASTE_PICKER_INPUT_ID,
        SHORTCUT_HELP_QUERY_ID,
        DIFF_QUERY_INPUT_ID,
    ]
    .into_iter()
    .chain(METADATA_FIELDS)
    .any(|id| input_hit(ctx, pos, id))
}

/// Check the last rendered input for an enabled hit in the foreground layer.
fn input_hit(ctx: &egui::Context, pos: egui::Pos2, id: &str) -> bool {
    ctx.read_response(egui::Id::new(id))
        .is_some_and(|response| {
            response.enabled()
                && response.interact_rect.contains(pos)
                && ctx.layer_id_at(pos) == Some(response.layer_id)
        })
}

/// Recognize egui TextEdit's Ctrl deletion keys without assigning them to the body.
fn text_edit_ctrl_delete(event: &egui::Event) -> bool {
    let egui::Event::Key {
        key,
        pressed: true,
        modifiers,
        ..
    } = event
    else {
        return false;
    };
    modifiers.ctrl
        && match key {
            egui::Key::H | egui::Key::U | egui::Key::W => true,
            // The app consumes command-modified K for its discovery shortcuts.
            egui::Key::K => !modifiers.command,
            _ => false,
        }
}

impl LocalPasteApp {
    /// Inspect native input before a close, without consuming the retained batch.
    ///
    /// # Arguments
    /// - `ctx`: Keyboard focus from the last rendered frame.
    /// - `events`: Ordered input awaiting a UI pass.
    ///
    /// # Returns
    /// Whether the batch can still change a draft.
    pub(super) fn has_editor_input(&self, ctx: &egui::Context, events: &[egui::Event]) -> bool {
        // Tab traverses single-line fields. A focus change earlier in this
        // batch can route it back to the editor, where it changes indentation.
        let mut field_focused = ctx.egui_wants_keyboard_input()
            && !self.editor_owns_paste(ctx)
            && self.pending_editor_open.is_none();
        // A hidden pass can't resolve focus. Include both sides of a pending
        // discovery dismissal, whether triggered by a click or a shortcut.
        let metadata = METADATA_FIELDS.map(egui::Id::new);
        let mut may_edit_metadata = [
            ctx.memory(|memory| memory.focused()),
            self.discovery_return_focus,
            self.discovery_focus_restore.map(|(id, _)| id),
        ]
        .into_iter()
        .flatten()
        .any(|id| metadata.contains(&id));
        // egui commits backward Tab traversal at the start of the next pass,
        // after this close check. Its previous focus is still visible here.
        may_edit_metadata |= ctx.input(|input| input.raw.events.iter().any(|event| {
            matches!(event, egui::Event::Key { key: egui::Key::Tab, pressed: true, modifiers, .. } if modifiers.shift)
        }));
        events.iter().any(|event| {
            let input = PendingInput::from_event(Some(ctx), event);
            if let egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                ..
            } = event
            {
                may_edit_metadata |= METADATA_FIELDS
                    .into_iter()
                    .any(|id| input_hit(ctx, *pos, id));
            }
            if may_edit_metadata && text_edit_ctrl_delete(event) {
                return true;
            }
            if field_focused
                && matches!(
                    event,
                    egui::Event::Key {
                        key: egui::Key::Tab,
                        pressed: true,
                        ..
                    }
                )
            {
                field_focused = false;
                may_edit_metadata = true;
                return false;
            }
            match input {
                PendingInput::Insert | PendingInput::Edit | PendingInput::NewPaste => true,
                PendingInput::ChangeFocus
                | PendingInput::PointerElsewhere
                | PendingInput::Cancel => {
                    field_focused = false;
                    false
                }
                _ => false,
            }
        })
    }

    /// # Returns
    /// Whether abandoning this failed switch would discard accepted editor input.
    pub(super) fn repair_has_queued_input(&self) -> bool {
        self.pending_editor_open
            .as_ref()
            .is_some_and(|opening| opening.waiting_for_retry() && !opening.input_batches.is_empty())
    }

    /// Protect the target's text while the outgoing paste remains editable.
    ///
    /// # Returns
    /// Whether the caller must stop before replacing the queued editor.
    pub(super) fn block_discarding_queued_input(&mut self) -> bool {
        if !self.repair_has_queued_input() {
            return false;
        }
        self.notify(
            "Save to resume queued input or press Escape to discard it.",
            None,
        );
        true
    }

    /// Keep deferred and fresh input in order across a retry of the pending switch.
    ///
    /// # Arguments
    /// - `ctx`: Previous widget layout used to recognize guarded pointer actions.
    /// - `batches`: Input slices, oldest first. Events for the current UI stay in place.
    pub(super) fn retain_pending_editor_input<'a>(
        &mut self,
        ctx: &egui::Context,
        batches: impl IntoIterator<Item = &'a mut Vec<egui::Event>>,
    ) {
        let Some(opening) = self.pending_editor_open.as_mut() else {
            return;
        };
        // The previous deferred slice is now in `batches`. Any new suffix can
        // belong to another control, including a query opened during repair.
        opening.append_tail_pending = false;
        let mut failed = opening.waiting_for_retry();
        if self.keyboard_overlay_open() {
            return;
        }
        // An older clipboard request cannot supply input to this editor. Resolve
        // each native slice before its paste events move into the replay queue.
        self.cancel_paste_as_new_intent();
        for events in batches {
            self.resolve_native_paste_intent(events);
            if failed {
                if let Some(save) = events.iter().position(|event| {
                    shortcuts::runtime_shortcut_action(event) == Some(RuntimeShortcutAction::Save)
                }) {
                    // Save retries the switch at the end of this UI pass. A later
                    // edit already belongs to the target, even in the same batch.
                    let mut later = events.split_off(save + 1);
                    self.retain_editor_slice(ctx, events, true);
                    self.retain_editor_slice(ctx, &mut later, false);
                    events.append(&mut later);
                    failed = false;
                    continue;
                }
            }
            self.retain_editor_slice(ctx, events, failed);
        }
    }

    /// Hold one slice for replay, allowing draft repairs only before a retry.
    fn retain_editor_slice(
        &mut self,
        ctx: &egui::Context,
        events: &mut Vec<egui::Event>,
        failed: bool,
    ) {
        let Some(opening) = self.pending_editor_open.as_mut() else {
            return;
        };
        let popup_open = egui::Popup::is_any_open(ctx);
        let combo = ui::InputCombo::active(ctx);
        // Save can already be in flight when a still-visible field or menu
        // receives Escape. Dismissing it must never cancel the queued edits.
        let cancel_queue = events.iter().any(discovery_escape)
            && !popup_open
            && !self.editor_find.focus_requested
            && !field_owns_escape(ctx);
        if failed {
            if self.focus_editor_next || opening.phase == EditorOpenPhase::Repairing {
                opening.phase = EditorOpenPhase::Repairing;
                if cancel_queue {
                    self.clear_pending_selection_request();
                } else if self.editor_find.open
                    && ctx.memory(|m| m.has_focus(egui::Id::new(EDITOR_FIND_INPUT_ID)))
                {
                    // A repair Save belongs to the outgoing draft. Find has
                    // no draft to save, so a retry from its query still covers
                    // the target, without ever replaying the query itself.
                    if let Some(retry) = events.iter().find(|event| {
                        shortcuts::runtime_shortcut_action(event)
                            == Some(RuntimeShortcutAction::Save)
                    }) {
                        opening
                            .input_batches
                            .push_back(EditorInputBatch::Native(vec![retry.clone()]));
                    }
                }
                return;
            }
        } else {
            // Rows and editor actions can move during a switch. The sidebar
            // search field stays put. Keep its press with the following query
            // so a slow load cannot turn search text into a body edit.
            if !matches!(opening.target, EditorOpenTarget::Picker { .. }) {
                events.retain(|event| match event {
                    egui::Event::PointerButton {
                        pos,
                        button,
                        pressed: true,
                        ..
                    } => {
                        *button == egui::PointerButton::Primary
                            && input_hit(ctx, *pos, SEARCH_INPUT_ID)
                    }
                    _ => true,
                });
            }
            if !opening.after_replay.is_empty() {
                opening.after_replay.append(events);
                return;
            }
        }
        let mut incoming = std::mem::take(events).into_iter();
        let mut retained = Vec::new();
        while let Some(event) = incoming.next() {
            // A combo owns type-ahead, navigation and dismissal only while
            // open. Keep handling explicit shortcuts such as the retry Save.
            if combo.is_some_and(|combo| combo.owns(&event, failed)) {
                events.push(event);
                continue;
            }
            let input = PendingInput::from_event(Some(ctx), &event);
            if input == PendingInput::Cancel && !cancel_queue {
                events.push(event);
                continue;
            }
            if failed {
                // An asynchronous error can arrive in the middle of a word. Keep
                // insertions together until an explicit gesture targets the draft.
                match input {
                    // Only a failed outgoing save makes correction keys a repair
                    // gesture. Otherwise wait for an explicit change of focus.
                    PendingInput::Edit | PendingInput::Navigation
                        if opening.phase == EditorOpenPhase::TargetUnavailable =>
                    {
                        if opening.after_replay.is_empty() {
                            retained.push(event);
                        } else {
                            opening.after_replay.push(event);
                        }
                        continue;
                    }
                    PendingInput::Insert if !opening.after_replay.is_empty() => {
                        opening.after_replay.push(event);
                        continue;
                    }
                    PendingInput::Insert | PendingInput::Other => {}
                    PendingInput::Save => {
                        // Retry the prerequisite now and save the queued edits on replay.
                        events.push(event.clone());
                    }
                    PendingInput::NewPaste
                        if !opening.input_batches.is_empty() || !retained.is_empty() =>
                    {
                        // Let the existing guard report its refusal while queued
                        // typing stays with the target editor.
                        events.push(event);
                        continue;
                    }
                    PendingInput::PointerElsewhere => {
                        // Toolbar and sidebar controls may be refused or leave
                        // the outgoing editor focused. Route the click on its own.
                        events.push(event);
                        continue;
                    }
                    PendingInput::Cancel => {
                        // A prefix typed for the target stays discarded with it.
                        self.clear_pending_selection_request();
                        events.extend(incoming);
                        return;
                    }
                    _ => {
                        opening.phase = EditorOpenPhase::Repairing;
                        events.push(event);
                        events.extend(incoming);
                        if cancel_queue {
                            self.clear_pending_selection_request();
                            return;
                        }
                        break;
                    }
                }
            }
            if input.ends_editor_input() {
                // The target editor owns its accepted edits and Save. Deliver a later
                // focus change only after those events have reached that editor.
                // Clipboard content is still in the creation request until its reply.
                let creating_with_content = matches!(
                    &opening.target,
                    EditorOpenTarget::Creating { content, .. } if !content.is_empty()
                );
                if input != PendingInput::Cancel
                    && (creating_with_content
                        || !opening.input_batches.is_empty()
                        || !retained.is_empty())
                    && !matches!(opening.target, EditorOpenTarget::Picker { .. })
                {
                    opening.after_replay.push(event);
                    opening.after_replay.extend(incoming);
                    break;
                } else {
                    self.pending_editor_open = None;
                    events.push(event);
                    events.extend(incoming);
                    return;
                }
            }
            if input != PendingInput::Other {
                retained.push(event);
                // Replay also applies Save after the widgets finish this slice.
                if input == PendingInput::Save && !incoming.as_slice().is_empty() {
                    opening
                        .input_batches
                        .push_back(EditorInputBatch::Native(std::mem::take(&mut retained)));
                }
            } else {
                // Replay a blur after earlier input, e.g. to cancel composition.
                // A focus change alone must not count as unsaved input.
                if matches!(event, egui::Event::WindowFocused(_))
                    && (!opening.input_batches.is_empty() || !retained.is_empty())
                {
                    retained.push(event.clone());
                }
                events.push(event);
            }
        }
        if !retained.is_empty() {
            opening
                .input_batches
                .push_back(EditorInputBatch::Native(retained));
        }
    }

    /// Replays the new editor's input only after all backend outcomes are reconciled.
    pub(super) fn replay_pending_editor_input(&mut self, ctx: &egui::Context) {
        // Dispatch the pending Save before replay can queue another one.
        if self.editor_shortcuts_blocked()
            || self
                .queued_save
                .as_ref()
                .is_some_and(|save| save.epoch == self.active_buffer_epoch)
        {
            return;
        }
        let Some(events) = self.take_ready_pending_editor_input() else {
            return;
        };
        self.focus_editor_next = true;
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(VIRTUAL_EDITOR_ID)));
        ctx.input_mut(|input| input.events.splice(0..0, events).for_each(drop));
        if self.pending_editor_open.is_some() {
            ctx.request_repaint();
        }
    }

    /// Preserve accepted insertions when the target will never load.
    ///
    /// The destination and caret are unavailable, so applying the edit
    /// commands to a different buffer could discard user text.
    pub(super) fn recover_queued_editor_input(&mut self) {
        let Some(mut opening) = self.pending_editor_open.take() else {
            return;
        };
        // Shift+Paste takes focus in its own slice. A terminal reply in that
        // frame leaves the following edits in the deferred native batch. Only
        // consume them here, so successful opens and repairs still route later
        // clicks and shortcuts after the original paste has replayed.
        if opening.append_tail_pending {
            let events = &mut self.deferred_discovery_events;
            let end = events
                .iter()
                .position(|event| {
                    // A release can activate a control pressed before the paste.
                    matches!(event, egui::Event::PointerButton { .. })
                        || PendingInput::from_event(None, event).ends_editor_input()
                })
                .unwrap_or(events.len());
            if end > 0 {
                opening
                    .input_batches
                    .push_back(EditorInputBatch::Native(events.drain(..end).collect()));
            }
        }
        opening.resume_following_input(&mut self.deferred_discovery_events);
        let before = self.backend_recovery_text.len();
        if let EditorOpenTarget::Creating { content, .. } = opening.target {
            self.backend_recovery_text.push_str(&content);
        }
        for batch in opening.input_batches {
            let events = match batch {
                EditorInputBatch::Native(events) | EditorInputBatch::Append(events) => events,
            };
            for command in commands_from_events(&events, true) {
                match command {
                    VirtualInputCommand::InsertText(text)
                    | VirtualInputCommand::Paste(text)
                    | VirtualInputCommand::ImeCommit(text) => {
                        self.backend_recovery_text.push_str(&text);
                    }
                    VirtualInputCommand::InsertNewline => self.backend_recovery_text.push('\n'),
                    VirtualInputCommand::InsertTab => self.backend_recovery_text.push('\t'),
                    _ => {}
                }
            }
        }
        if self.backend_recovery_text.len() != before {
            self.deferred_close_started_at = None;
            self.backend_recovery_copied = false;
        }
    }

    /// Takes one input slice retained with an editor open once its paste has loaded.
    ///
    /// # Returns
    /// The retained events in arrival order, or `None` while the load is outstanding.
    pub(super) fn take_ready_pending_editor_input(&mut self) -> Option<Vec<egui::Event>> {
        let EditorOpenPhase::Ready(epoch) = self.pending_editor_open.as_ref()?.phase else {
            return None;
        };
        let mut opening = self.pending_editor_open.take()?;
        if epoch != self.active_buffer_epoch
            || self.selected_id.as_deref() != opening.id()
            || self.selected_paste.is_none()
        {
            return None;
        }
        // Even without body edits, the new editor takes focus in this pass.
        // Release a subsequent search click for the next pass.
        let batch = opening.input_batches.pop_front();
        if !opening.input_batches.is_empty() {
            self.pending_editor_open = Some(opening);
        } else {
            opening.resume_following_input(&mut self.deferred_discovery_events);
        }
        Some(match batch? {
            EditorInputBatch::Native(events) => events,
            EditorInputBatch::Append(mut events) => {
                self.prepare_editor_append(&mut events);
                events
            }
        })
    }
}
