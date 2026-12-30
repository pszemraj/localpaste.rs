//! Retain and replay input while ownership moves to a new editor.

use super::ui::shortcut_help::discovery_escape;
use super::*;

/// The editor target and its initial caret placement after loading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum EditorOpenTarget {
    /// The worker has yet to assign a paste id.
    Creating(u64),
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
    /// A later focus change must not be mistaken for fresh repair input.
    after_replay: Vec<egui::Event>,
    pub(super) phase: EditorOpenPhase,
}

/// Input belongs to the target unless the user returns to the outgoing draft.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EditorOpenPhase {
    Opening,
    /// Save retries a failed outgoing save or target lock and covers queued edits.
    AwaitingRetry,
    /// Interaction with the outgoing draft keeps subsequent retries on it.
    Repairing,
    /// Only this loaded editor epoch may consume the queued input.
    Ready(u64),
}

impl PendingEditorOpen {
    /// # Returns
    /// Whether a failed prerequisite needs a deliberate retry before selection can change.
    pub(super) fn waiting_for_retry(&self) -> bool {
        matches!(
            self.phase,
            EditorOpenPhase::AwaitingRetry | EditorOpenPhase::Repairing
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
            EditorOpenTarget::Creating(_) => None,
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
    ChangeFocus,
    NewPaste,
    PointerElsewhere,
    Cancel,
    Other,
}

impl PendingInput {
    /// Classify once for both the normal load and failed-save paths.
    fn from_event(ctx: &egui::Context, event: &egui::Event) -> Self {
        if discovery_escape(event) {
            return Self::Cancel;
        }
        match shortcuts::runtime_shortcut_action(event) {
            Some(RuntimeShortcutAction::PlainPaste | RuntimeShortcutAction::PasteIntoEditor) => {
                Self::Insert
            }
            Some(RuntimeShortcutAction::Save) => Self::Save,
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
                } if targets_draft_input(ctx, *pos) => Self::ChangeFocus,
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
                    Some(_) => Self::Edit,
                    None => Self::Other,
                },
            },
        }
    }
}

/// A click can claim typing for the outgoing UI through the body or a text field.
fn targets_draft_input(ctx: &egui::Context, pos: egui::Pos2) -> bool {
    [
        VIRTUAL_EDITOR_ID,
        SEARCH_INPUT_ID,
        TITLE_INPUT_ID,
        PROPERTIES_NAME_INPUT_ID,
        PROPERTIES_TAGS_INPUT_ID,
        EDITOR_FIND_INPUT_ID,
    ]
    .into_iter()
    .any(|input| {
        ctx.read_response(egui::Id::new(input))
            .is_some_and(|response| {
                response.enabled()
                    && response.interact_rect.contains(pos)
                    && ctx.layer_id_at(pos) == Some(response.layer_id)
            })
    })
}

impl LocalPasteApp {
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
        if self.keyboard_overlay_open() {
            return;
        }
        let Some(opening) = self.pending_editor_open.as_ref() else {
            return;
        };
        let mut failed = opening.waiting_for_retry();
        for events in batches {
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
        if failed {
            if self.focus_editor_next || opening.phase == EditorOpenPhase::Repairing {
                opening.phase = EditorOpenPhase::Repairing;
                if events.iter().any(discovery_escape) {
                    self.clear_pending_selection_request();
                }
                return;
            }
        } else {
            // Coordinates describe the outgoing layout. Replaying a press
            // after the rows move can select or delete a different paste.
            if !matches!(opening.target, EditorOpenTarget::Picker { .. }) {
                events.retain(|event| {
                    !matches!(event, egui::Event::PointerButton { pressed: true, .. })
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
            let input = PendingInput::from_event(ctx, &event);
            if failed {
                // An asynchronous error can arrive in the middle of a word. Keep
                // insertions together until an explicit gesture targets the draft.
                match input {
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
                        if events.iter().any(discovery_escape) {
                            self.clear_pending_selection_request();
                            return;
                        }
                        break;
                    }
                }
            }
            if matches!(
                input,
                PendingInput::Cancel
                    | PendingInput::ChangeFocus
                    | PendingInput::NewPaste
                    | PendingInput::PointerElsewhere
            ) {
                // The target editor owns its accepted edits and Save. Deliver a later
                // focus change only after those events have reached that editor.
                if input != PendingInput::Cancel
                    && (!opening.input_batches.is_empty() || !retained.is_empty())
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
            } else {
                // Apply native focus immediately and preserve its position in the replay.
                if matches!(event, egui::Event::WindowFocused(_)) {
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
        if self.editor_shortcuts_blocked() {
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
        let batch = opening.input_batches.pop_front()?;
        if !opening.input_batches.is_empty() {
            self.pending_editor_open = Some(opening);
        } else if !opening.after_replay.is_empty() {
            opening
                .after_replay
                .append(&mut self.deferred_discovery_events);
            self.deferred_discovery_events = opening.after_replay;
        }
        Some(match batch {
            EditorInputBatch::Native(events) => events,
            EditorInputBatch::Append(mut events) => {
                self.prepare_editor_append(&mut events);
                events
            }
        })
    }
}
