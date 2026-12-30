//! Paste-intent helpers for new-paste and open-paste clipboard routing.

use super::*;

/// Keyboard ownership state used to route global shortcuts around text inputs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum KeyboardFocusState {
    EditorFocused,
    OtherInputFocused,
    Unfocused,
}

/// Clipboard acceptance policy for creating new paste entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClipboardCreatePolicy {
    // The explicit palette action should preserve whitespace-only payloads.
    ExplicitPasteAsNew,
    // Implicit global Ctrl/Cmd+V-to-new-paste keeps existing non-whitespace gate.
    ImplicitGlobalShortcut,
}

/// Ownership of a pending native paste-as-new request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PasteAsNewIntent {
    Idle,
    Requested(Instant),
    Canceled(Instant),
}

impl LocalPasteApp {
    /// Captures native paste modifiers before discovery splits input across frames.
    ///
    /// Egui-winit replaces Command+V with Paste, whose text carries no modifiers.
    /// An ordered key marker preserves the observed chord when a deferred slice
    /// is replayed after Command or Shift has been released.
    ///
    /// # Arguments
    /// - `input`: Native events in arrival order.
    /// - `modifiers`: Modifier state carried across native batches.
    pub(super) fn stage_native_paste_shortcuts(
        input: &mut egui::RawInput,
        modifiers: &mut egui::Modifiers,
    ) {
        let mut events = Vec::with_capacity(input.events.len());
        let mut paste_key_pending = false;
        for event in std::mem::take(&mut input.events) {
            match &event {
                egui::Event::ModifiersChanged(changed) => *modifiers = *changed,
                egui::Event::WindowFocused(false) => *modifiers = egui::Modifiers::NONE,
                _ => {}
            }
            if matches!(
                shortcuts::runtime_shortcut_action(&event),
                Some(RuntimeShortcutAction::PlainPaste | RuntimeShortcutAction::PasteIntoEditor)
            ) {
                paste_key_pending = true;
            }
            if matches!(event, egui::Event::Paste(_)) {
                if !paste_key_pending
                    && shortcuts::native_paste_shortcut_action(&event, *modifiers).is_some()
                {
                    events.push(egui::Event::Key {
                        key: egui::Key::V,
                        physical_key: None,
                        pressed: true,
                        repeat: false,
                        modifiers: *modifiers,
                    });
                }
                paste_key_pending = false;
            }
            events.push(event);
        }
        input.events = events;
    }

    /// Merges a newly observed paste payload into the current frame snapshot.
    ///
    /// Keeps the most complete payload deterministically so shorter/partial
    /// duplicates cannot replace fuller clipboard text.
    ///
    /// # Arguments
    /// - `observed`: In/out frame-local paste payload accumulator.
    /// - `candidate`: Newly observed clipboard text candidate.
    pub(super) fn merge_pasted_text(observed: &mut Option<String>, candidate: &str) {
        let Some(current) = observed.as_mut() else {
            *observed = Some(candidate.to_string());
            return;
        };
        if current == candidate {
            return;
        }

        // Prefer cheap length checks before expensive substring scans on large payloads.
        match candidate.len().cmp(&current.len()) {
            std::cmp::Ordering::Greater => *current = candidate.to_string(),
            std::cmp::Ordering::Less => {}
            std::cmp::Ordering::Equal => {
                // Equal byte lengths but different strings: prefer more scalar values
                // (rare UTF-8 tie-breaker), otherwise keep the existing payload.
                if candidate.chars().count() > current.chars().count() {
                    *current = candidate.to_string();
                }
            }
        }
    }

    /// Returns whether clipboard text should create a new paste.
    ///
    /// # Arguments
    /// - `text`: Clipboard payload text to evaluate.
    /// - `policy`: Routing intent that determines whitespace handling.
    ///
    /// # Returns
    /// `true` when the payload qualifies under the selected policy.
    pub(super) fn should_create_paste_from_clipboard(
        text: &str,
        policy: ClipboardCreatePolicy,
    ) -> bool {
        match policy {
            ClipboardCreatePolicy::ExplicitPasteAsNew => !text.is_empty(),
            ClipboardCreatePolicy::ImplicitGlobalShortcut => !text.trim().is_empty(),
        }
    }

    /// Cancels an explicit request while retaining the time needed to drop its reply.
    pub(super) fn cancel_paste_as_new_intent(&mut self) {
        if let PasteAsNewIntent::Requested(requested_at) = self.paste_as_new_intent {
            self.paste_as_new_intent = PasteAsNewIntent::Canceled(requested_at);
        }
    }

    /// Discards a canceled native clipboard reply before any text widget sees it.
    ///
    /// Egui paste events carry text without request identity. A newer observed
    /// paste shortcut therefore supersedes the canceled request; otherwise its
    /// next payload without a recognized shortcut is discarded within the wait window.
    /// A reply arriving with Command held is indistinguishable from a fresh
    /// native shortcut, so the observed shortcut takes precedence.
    ///
    /// # Arguments
    /// - `ctx`: Context whose native paste events are filtered before rendering.
    pub(super) fn discard_canceled_clipboard_reply(&mut self, ctx: &egui::Context) {
        if self.keyboard_overlay_open() || self.mutation_shortcut_block_reason().is_some() {
            self.cancel_paste_as_new_intent();
        }
        let PasteAsNewIntent::Canceled(requested_at) = self.paste_as_new_intent else {
            return;
        };
        ctx.input_mut(|input| {
            if requested_at.elapsed() >= PASTE_AS_NEW_CLIPBOARD_WAIT_TIMEOUT {
                self.paste_as_new_intent = PasteAsNewIntent::Idle;
                return;
            }
            let mut suppress = true;
            let mut discarded = false;
            input.events.retain(|event| {
                if matches!(event, egui::Event::Key {
                    key: egui::Key::V, pressed: true, modifiers, ..
                } if modifiers.command)
                {
                    suppress = false;
                }
                if suppress && matches!(event, egui::Event::Paste(_)) {
                    discarded = true;
                    return false;
                }
                true
            });
            if !suppress || discarded {
                self.paste_as_new_intent = PasteAsNewIntent::Idle;
            }
        });
    }

    /// Requests system paste and marks the result to be routed as new paste content.
    ///
    /// # Arguments
    /// - `ctx`: Egui context used to dispatch viewport paste requests.
    pub(super) fn request_paste_as_new(&mut self, ctx: &egui::Context) {
        if self.mutation_shortcut_block_reason().is_some() {
            self.set_mutation_shortcut_blocked_status();
            return;
        }
        self.paste_as_new_intent = PasteAsNewIntent::Requested(Instant::now());
        ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaste);
    }

    /// # Returns
    /// Whether the focused editor takes Shift+Paste at its caret.
    pub(super) fn editor_owns_paste(&self, ctx: &egui::Context) -> bool {
        self.focus_editor_next
            || self.virtual_editor_state.has_focus
            || ctx.memory(|memory| memory.has_focus(egui::Id::new(VIRTUAL_EDITOR_ID)))
    }

    /// Remove clipboard payloads, leaving shortcut markers for normal dispatch.
    ///
    /// # Returns
    /// The text of each paste in event order.
    pub(super) fn take_paste_payloads(events: &mut Vec<egui::Event>) -> Vec<String> {
        let mut texts = Vec::new();
        events.retain_mut(|event| {
            if let egui::Event::Paste(text) = event {
                texts.push(std::mem::take(text));
                return false;
            }
            true
        });
        texts
    }

    /// Bind Shift+Paste to the chosen row before polling backend replies.
    /// A search refresh, failed switch or missing row can change selection in
    /// this frame. Only the UI pass may replay the payload into a loaded body.
    ///
    /// # Arguments
    /// - `ctx`: Context holding the editor's keyboard focus.
    /// - `events`: The current input slice after discovery and selection changes are separated.
    pub(super) fn stage_pending_append(
        &mut self,
        ctx: &egui::Context,
        events: &mut Vec<egui::Event>,
    ) {
        if self.editor_paste_target().is_some()
            && self.pending_editor_open.is_none()
            && !self.editor_shortcuts_blocked()
            && !self.editor_owns_paste(ctx)
            && events.iter().any(|event| {
                shortcuts::runtime_shortcut_action(event)
                    == Some(RuntimeShortcutAction::PasteIntoEditor)
            })
        {
            self.queue_editor_append(Self::take_paste_payloads(events));
        }
    }

    /// Resolve the append target before staging or dispatching Shift+Paste.
    ///
    /// # Returns
    /// The pending selection, current paste or first visible row, in that order.
    /// Without a target the first clipboard payload creates a new editor.
    pub(super) fn editor_paste_target(&self) -> Option<&str> {
        // Appending to the outgoing paste would re-dirty it and stall the switch.
        self.pending_selection_id
            .as_deref()
            .or(self.selected_id.as_deref())
            .or_else(|| self.pastes.first().map(|paste| paste.id.as_str()))
    }

    /// Appends clipboard text to the end of the open paste.
    ///
    /// Routing only calls this when the editor lacks focus; a focused editor
    /// receives `Ctrl/Cmd+Shift+V` as an ordinary paste at its caret. A switch
    /// waiting on the outgoing paste's save, or a selection still loading,
    /// receives the text once its paste loads; with no selection at all, the
    /// top sidebar paste does. An empty list leaves nothing to append to, so
    /// the text becomes a new paste.
    ///
    /// # Arguments
    /// - `ctx`: Context used to apply the editor edit and request focus.
    /// - `texts`: Clipboard payloads of the `Ctrl/Cmd+Shift+V` presses in one
    ///   input batch, in press order.
    pub(super) fn paste_into_editor(&mut self, ctx: &egui::Context, texts: Vec<String>) {
        if !texts.is_empty() {
            self.queue_editor_append(texts);
            self.replay_pending_editor_input(ctx);
        }
    }

    /// Keep the payload with its target, ready for this UI pass or a later load.
    fn queue_editor_append(&mut self, mut texts: Vec<String>) {
        texts.retain(|text| !text.is_empty());
        if texts.is_empty() {
            return;
        }
        let Some(id) = self.editor_paste_target().map(str::to_owned) else {
            self.create_new_paste_with_content(texts.concat());
            return;
        };
        let events = texts.into_iter().map(egui::Event::Paste).collect();
        if let Some(opening) = self
            .pending_editor_open
            .as_mut()
            .filter(|opening| opening.id() == Some(id.as_str()))
        {
            // An append from outside the editor can arrive while the outgoing
            // draft needs repair. Keep the earlier edits and their save order.
            opening
                .input_batches
                .push_back(EditorInputBatch::Append(events));
            return;
        }
        self.pending_editor_open = Some(PendingEditorOpen::new(
            EditorOpenTarget::Append(id.clone()),
            events,
        ));
        // A fallback row can be busy too. Register the payload before taking
        // its lock so the same explicit retry owns it as for a sidebar switch.
        if self.selected_id.as_deref() != Some(id.as_str())
            && self.pending_selection_id.as_deref() != Some(id.as_str())
            && !self.select_paste(id.clone())
        {
            self.pending_editor_open = None;
            return;
        }
        if self
            .selected_paste
            .as_ref()
            .is_some_and(|paste| paste.id == id)
        {
            self.finish_editor_open();
        }
    }

    /// Moves the caret to the end and starts the first append payload on its own line.
    ///
    /// # Arguments
    /// - `events`: First input slice, beginning with the clipboard payload to append.
    pub(super) fn prepare_editor_append(&mut self, events: &mut [egui::Event]) {
        let Some(egui::Event::Paste(text)) = events.first_mut() else {
            return;
        };
        // An abandoned composition can restore its old caret when canceled.
        if self.cancel_virtual_ime_preedit_if_active(Instant::now()) {
            self.mark_dirty();
        }
        self.ensure_editor_find_matches_current();
        self.editor_find.focus_requested = false;
        let end = self.virtual_editor_buffer.len_chars();
        self.virtual_editor_state.set_cursor(end, end);
        if end > 0
            && !matches!(
                self.virtual_editor_buffer
                    .slice_chars(end - 1..end)
                    .as_str(),
                "\n" | "\r"
            )
        {
            text.insert(0, '\n');
        }
    }

    /// Returns whether a virtual paste command should be skipped due to explicit paste-as-new intent.
    ///
    /// # Arguments
    /// - `command`: Candidate virtual editor command for this frame.
    ///
    /// # Returns
    /// `true` when a pending explicit paste-as-new intent should consume the paste event instead.
    pub(super) fn should_skip_virtual_command_for_paste_as_new(
        &self,
        command: &VirtualInputCommand,
    ) -> bool {
        matches!(self.paste_as_new_intent, PasteAsNewIntent::Requested(_))
            && matches!(command, VirtualInputCommand::Paste(_))
    }

    /// Consumes a pending explicit paste-as-new intent and dispatches create when clipboard text exists.
    ///
    /// # Arguments
    /// - `pasted_text`: Optional clipboard text captured from current-frame egui events.
    /// # Returns
    /// `true` when clipboard text was consumed and routed into `CreatePaste`.
    pub(super) fn maybe_consume_explicit_paste_as_new(
        &mut self,
        pasted_text: &mut Option<String>,
    ) -> bool {
        let PasteAsNewIntent::Requested(requested_at) = self.paste_as_new_intent else {
            return false;
        };
        if self.mutation_shortcut_block_reason().is_some() || self.keyboard_overlay_open() {
            // Overlay ownership and restore fences also cancel older clipboard
            // intents whose payload arrives after the overlay opens.
            self.cancel_paste_as_new_intent();
            return false;
        }
        if let Some(text) = pasted_text.take() {
            // The reply has arrived; completing it must not leave a canceled
            // request marker that would discard the next independent paste.
            self.paste_as_new_intent = PasteAsNewIntent::Idle;
            if Self::should_create_paste_from_clipboard(
                text.as_str(),
                ClipboardCreatePolicy::ExplicitPasteAsNew,
            ) {
                self.create_new_paste_with_content(text);
                return true;
            }
            self.notify("Clipboard was empty.", None);
            return false;
        }
        if requested_at.elapsed() >= PASTE_AS_NEW_CLIPBOARD_WAIT_TIMEOUT {
            self.cancel_paste_as_new_intent();
            self.notify("Paste-as-new clipboard request timed out; try again.", None);
        }
        false
    }

    /// Decides whether paste-as-new should request clipboard text from the viewport.
    ///
    /// # Arguments
    /// - `request_paste_as_new`: Whether paste-as-new routing is requested this frame.
    /// - `pasted_text`: Clipboard payload already observed in this frame, if any.
    ///
    /// # Returns
    /// `true` when a viewport paste request is still needed to fetch clipboard text.
    pub(super) fn should_request_viewport_paste_for_new(
        &self,
        request_paste_as_new: bool,
        pasted_text: Option<&str>,
    ) -> bool {
        request_paste_as_new && pasted_text.is_none()
    }

    /// Routes an unfocused paste event into a new paste when the global contract allows it.
    ///
    /// # Arguments
    /// - `pasted_text`: Clipboard payload observed for this frame, if any.
    /// - `editor_focus_active`: Whether the virtual editor currently owns focus.
    /// - `wants_keyboard_input`: Whether egui reports focused text input elsewhere.
    /// - `virtual_paste_consumed`: Whether the editor already consumed the paste event.
    ///
    /// # Returns
    /// `true` when the clipboard payload was turned into `CreatePaste`.
    pub(super) fn maybe_route_implicit_global_clipboard_create(
        &mut self,
        pasted_text: Option<String>,
        editor_focus_active: bool,
        wants_keyboard_input: bool,
        virtual_paste_consumed: bool,
    ) -> bool {
        if self.mutation_shortcut_block_reason().is_some()
            || self.keyboard_overlay_open()
            || editor_focus_active
            || wants_keyboard_input
            || virtual_paste_consumed
        {
            return false;
        }
        let Some(text) = pasted_text else {
            return false;
        };
        if Self::should_create_paste_from_clipboard(
            text.as_str(),
            ClipboardCreatePolicy::ImplicitGlobalShortcut,
        ) {
            self.create_new_paste_with_content(text);
            return true;
        }
        // A shortcut that does nothing visible would read as a broken paste.
        self.notify("Clipboard holds only whitespace; no paste created.", None);
        false
    }

    /// Resolves plain paste shortcut requests from post-layout focus state.
    ///
    /// # Arguments
    /// - `shortcut_pressed`: Whether plain command+V was pressed this frame.
    /// - `focus_state`: Keyboard ownership state after layout.
    /// - `saw_virtual_paste`: Whether virtual command extraction already observed paste.
    ///
    /// # Returns
    /// Tuple of `(request_virtual_paste, request_new_paste)`.
    pub(super) fn resolve_plain_paste_shortcut_request(
        &self,
        shortcut_pressed: bool,
        focus_state: KeyboardFocusState,
        saw_virtual_paste: bool,
    ) -> (bool, bool) {
        if !shortcut_pressed || self.keyboard_overlay_open() {
            return (false, false);
        }
        match focus_state {
            KeyboardFocusState::EditorFocused => (!saw_virtual_paste, false),
            // Respect focused non-editor text inputs (search, palette query, metadata fields).
            KeyboardFocusState::OtherInputFocused => (false, false),
            KeyboardFocusState::Unfocused => (false, true),
        }
    }

    /// Derives keyboard ownership state from editor and egui focus snapshots.
    ///
    /// # Arguments
    /// - `editor_focus_active`: Whether the virtual editor currently owns focus.
    /// - `wants_keyboard_input`: Whether egui reports focused keyboard input elsewhere.
    ///
    /// # Returns
    /// A [`KeyboardFocusState`] used by global shortcut routing.
    pub(super) fn keyboard_focus_state(
        editor_focus_active: bool,
        wants_keyboard_input: bool,
    ) -> KeyboardFocusState {
        if editor_focus_active {
            KeyboardFocusState::EditorFocused
        } else if wants_keyboard_input {
            KeyboardFocusState::OtherInputFocused
        } else {
            KeyboardFocusState::Unfocused
        }
    }

    /// Returns whether the global delete-selected shortcut should run this frame.
    ///
    /// When the virtual editor or any other text input owns keyboard focus, the
    /// delete-selected chords (`Ctrl/Cmd+Delete`, and `Cmd+Backspace` on macOS)
    /// belong to native text-editing behavior instead of deleting the selected paste.
    ///
    /// # Arguments
    /// - `focus_state`: Focus/ownership context for the current shortcut frame.
    ///
    /// # Returns
    /// `true` only when no text-input context owns keyboard input.
    pub(super) fn should_route_delete_selected_shortcut(
        &self,
        focus_state: KeyboardFocusState,
    ) -> bool {
        matches!(focus_state, KeyboardFocusState::Unfocused)
    }
}
