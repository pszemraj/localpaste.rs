//! Keyboard shortcut help surface.

use super::super::shortcuts::{
    platform_shortcut_keys, ShortcutHelpEntry, RUNTIME_SHORTCUTS, STATIC_SHORTCUT_SECTIONS,
};
use super::super::virtual_editor::uses_mac_shortcuts;
use super::super::*;
use super::ModalWindowExt as _;
use eframe::egui;

impl LocalPasteApp {
    /// Render ordered native event slices on either side of discovery focus changes.
    ///
    /// Earlier input must finish in its current widget before an opening or
    /// dismissal chord transfers ownership. Deferred events precede newly arrived
    /// events, and each rendered slice consumes at least one queued event.
    ///
    /// # Arguments
    /// - `ctx`: Context used to request the next ordered frame.
    /// - `input`: Native batch edited before egui derives focus or pointer state.
    pub(in crate::app) fn stage_discovery_input(
        &mut self,
        ctx: &egui::Context,
        input: &mut egui::RawInput,
    ) {
        let mut events = std::mem::take(&mut self.deferred_discovery_events);
        events.append(&mut input.events);
        self.retain_pending_editor_input(&mut events);
        let mut completed_paste_action = None;
        let mut current_paste_action = None;
        let first_boundary = events.iter().enumerate().find_map(|(index, event)| {
            let action = shortcuts::runtime_shortcut_action(event);
            let paste_shortcut = matches!(
                action,
                Some(RuntimeShortcutAction::PlainPaste | RuntimeShortcutAction::PasteIntoEditor)
            );
            let paste_owner_changes = paste_shortcut
                && completed_paste_action.is_some_and(|previous| Some(previous) != action);
            if paste_shortcut {
                current_paste_action = action;
            }
            if matches!(event, egui::Event::Paste(_)) {
                completed_paste_action = current_paste_action;
            }
            (opens_input_owner(event)
                || paste_owner_changes
                || (self.discovery_open() && discovery_escape(event))
                || self.discovery_accepts_enter(event, index > 0))
            .then_some(index)
        });
        // Opening needs a rendered sizing pass before its query accepts input.
        // Dismissal can immediately deliver its suffix to the existing opener.
        let split_at = first_boundary.and_then(|index| {
            let only_modifiers_before = events
                .iter()
                .take(index)
                .all(|event| matches!(event, egui::Event::ModifiersChanged(_)));
            if index > 0 && !only_modifiers_before {
                Some(index)
            } else if events
                .get(index)
                .is_some_and(|event| self.discovery_boundary_closes(event))
            {
                events
                    .iter()
                    .enumerate()
                    .skip(index + 1)
                    .find_map(|(index, event)| {
                        (opens_input_owner(event)
                            || discovery_escape(event)
                            || self.discovery_accepts_enter(event, true))
                        .then_some(index)
                    })
            } else {
                Some(index + 1)
            }
        });
        // Finish a paste that can create an editor before dispatching its suffix.
        // Shift+Paste can keep a whole batch when it has an append target.
        let mut split_at = split_at.unwrap_or(events.len());
        let plain_creates = matches!(
            self.paste_as_new_intent,
            crate::app::PasteAsNewIntent::Requested(_)
        ) || (!ctx.egui_wants_keyboard_input()
            && !self.focus_editor_next
            && !self.virtual_editor_state.has_focus);
        let shift_creates = self.editor_paste_target().is_none();
        if plain_creates || shift_creates {
            let mut creates = plain_creates;
            for (index, event) in events.iter().take(split_at).enumerate() {
                match shortcuts::runtime_shortcut_action(event) {
                    Some(RuntimeShortcutAction::PasteIntoEditor) => creates = shift_creates,
                    Some(RuntimeShortcutAction::PlainPaste) => creates = plain_creates,
                    _ => {}
                }
                if creates && matches!(event, egui::Event::Paste(_)) {
                    split_at = index + 1;
                    break;
                }
            }
        }
        if split_at < events.len() {
            // Logical ownership follows event order even if RawInput.focused
            // already reports the native window's newer activation state.
            self.deferred_discovery_events = events.split_off(split_at);
            ctx.request_repaint();
        }
        input.events = events;
    }

    /// Holds editor events with their accepted creation or picker selection until its load completes.
    fn retain_pending_editor_input(&mut self, events: &mut Vec<egui::Event>) {
        if self.keyboard_overlay_open() {
            return;
        }
        let Some(opening) = self.pending_editor_open.as_mut() else {
            return;
        };
        if self.pending_selection_id.is_some()
            && matches!(opening.target, EditorOpenTarget::AwaitingSaveRetry(_))
        {
            // The current editor needs its keyboard and pointer to repair the failed save.
            if events.iter().any(discovery_escape) {
                self.clear_pending_selection_request();
            }
            return;
        }
        let mut incoming = std::mem::take(events).into_iter();
        while let Some(event) = incoming.next() {
            let action = shortcuts::runtime_shortcut_action(&event);
            // Delete-selected also edits text (Cmd+Backspace deletes to line start).
            // Save belongs to the same editor as the edits preceding it.
            let editor_action = matches!(
                action,
                Some(
                    RuntimeShortcutAction::PlainPaste
                        | RuntimeShortcutAction::PasteIntoEditor
                        | RuntimeShortcutAction::DeleteSelected
                        | RuntimeShortcutAction::Save
                )
            );
            let cancel = discovery_escape(&event);
            if cancel
                || matches!(event, egui::Event::PointerButton { pressed: true, .. })
                || (action.is_some() && !editor_action)
            {
                // A new editor owns its accepted edits and Save. Deliver a later
                // focus change only after those events have reached that editor.
                let destination = if !cancel
                    && !opening.input_events.is_empty()
                    && !matches!(opening.target, EditorOpenTarget::Picker { .. })
                {
                    &mut self.deferred_discovery_events
                } else {
                    self.pending_editor_open = None;
                    events
                };
                destination.push(event);
                destination.extend(incoming);
                break;
            }
            let editor_event = editor_action
                || !commands_from_events(std::slice::from_ref(&event), true).is_empty();
            if editor_event {
                opening.input_events.push(event);
            } else {
                // Apply native focus immediately and preserve its position in the replay.
                if matches!(event, egui::Event::WindowFocused(_)) {
                    opening.input_events.push(event.clone());
                }
                events.push(event);
            }
        }
    }

    /// Replays the new editor's input only after all backend outcomes are reconciled.
    pub(in crate::app) fn replay_pending_editor_input(&mut self, ctx: &egui::Context) {
        let Some(events) = self.take_ready_pending_editor_input() else {
            return;
        };
        self.focus_editor_next = true;
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(VIRTUAL_EDITOR_ID)));
        ctx.input_mut(|input| input.events.splice(0..0, events).for_each(drop));
    }

    /// Takes the editor input retained with an editor open once its paste has loaded.
    ///
    /// # Returns
    /// The retained events in arrival order, or `None` while the load is outstanding.
    pub(in crate::app) fn take_ready_pending_editor_input(&mut self) -> Option<Vec<egui::Event>> {
        let epoch = self.pending_editor_open.as_ref()?.ready_epoch?;
        let opening = self.pending_editor_open.take()?;
        (epoch == self.active_buffer_epoch
            && self.selected_id.as_deref() == opening.id()
            && self.selected_paste.is_some())
        .then_some(opening.input_events)
    }

    /// Whether a discovery query owns keyboard input independently of version dialogs.
    fn discovery_open(&self) -> bool {
        self.command_palette_open || self.paste_picker_open || self.shortcut_help_open
    }

    /// Whether Enter can transfer a focused query into an available command or result.
    /// Earlier edits must render first before availability can be evaluated.
    fn discovery_accepts_enter(&self, event: &egui::Event, has_earlier_events: bool) -> bool {
        if !matches!(event, egui::Event::Key {
            key: egui::Key::Enter, pressed: true, modifiers, ..
        } if modifiers.is_none())
        {
            return false;
        }
        // These surfaces own keyboard input even before their first visible
        // pass has published and focused a query accessibility node.
        if self.command_palette_open {
            return has_earlier_events || !self.command_palette_actions().is_empty();
        }
        if self.paste_picker_open {
            return has_earlier_events
                || if self.paste_picker_query.trim().is_empty() {
                    !self.all_pastes.is_empty()
                } else {
                    !self.palette_search_results.is_empty()
                };
        }
        false
    }

    /// Whether this boundary dismisses the currently open discovery workflow.
    fn discovery_boundary_closes(&self, event: &egui::Event) -> bool {
        discovery_escape(event) && self.discovery_open()
            || match shortcuts::runtime_shortcut_action(event) {
                Some(
                    RuntimeShortcutAction::ToggleCommandPalette
                    | RuntimeShortcutAction::ToggleCommandPaletteLegacy,
                ) => self.command_palette_open,
                Some(RuntimeShortcutAction::TogglePastePicker) => self.paste_picker_open,
                Some(RuntimeShortcutAction::ToggleShortcutHelp) => self.shortcut_help_open,
                _ => false,
            }
    }

    /// Transfer focus before background inputs can consume this slice's query text.
    pub(in crate::app) fn focus_discovery_input(&mut self, ctx: &egui::Context) {
        let input_id = if self.command_palette_open {
            COMMAND_PALETTE_INPUT_ID
        } else if self.paste_picker_open {
            PASTE_PICKER_INPUT_ID
        } else if self.shortcut_help_open {
            "shortcut_help_query"
        } else {
            return;
        };
        // A menu left open behind the new surface would draw over it, and an
        // open scope menu would keep claiming its arrows, Enter, and Escape.
        egui::Popup::close_all(ctx);
        ctx.memory_mut(|memory| memory.interrupt_ime());
        if self.cancel_virtual_ime_preedit_if_active(Instant::now()) {
            self.mark_dirty();
        }
        self.virtual_editor_state.has_focus = false;
        self.focus_editor_next = false;
        // Cold floating windows have no query node during their sizing pass.
        // Their visible renderer takes focus before creating the TextEdit.
        if let Some(response) = ctx.read_response(egui::Id::new(input_id)) {
            response.request_focus();
        } else {
            // The opener must stop consuming input while the new query sizes.
            // Accessibility can safely publish root focus until the visible
            // renderer creates and focuses the query node.
            ctx.memory_mut(|memory| {
                if let Some(id) = memory.focused() {
                    memory.surrender_focus(id);
                }
            });
        }
    }

    /// Dismiss discovery at the start of its ordered slice, before the opener renders.
    ///
    /// # Arguments
    /// - `ctx`: Context whose focus and current Escape event are updated.
    /// - `event`: The current ordered native event.
    ///
    /// # Returns
    /// `true` when Escape dismissed an open discovery surface.
    pub(in crate::app) fn dismiss_discovery_on_escape(
        &mut self,
        ctx: &egui::Context,
        event: &egui::Event,
    ) -> bool {
        if !self.discovery_open() || !discovery_escape(event) {
            return false;
        }
        // An open popup, such as the picker's scope menu, closes first.
        if egui::Popup::is_any_open(ctx) {
            return false;
        }
        if self.picker_delete_transition_active() {
            ctx.input_mut(|input| {
                input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
            });
            self.set_picker_delete_transition_blocked_status();
            return true;
        }
        self.command_palette_open = false;
        self.close_paste_picker();
        self.shortcut_help_open = false;
        self.shortcut_help_focus_requested = false;
        ctx.input_mut(|input| {
            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
        });
        self.restore_discovery_focus(ctx);
        true
    }

    /// Preserve the original input when opening or switching discovery surfaces.
    pub(in crate::app) fn remember_discovery_focus(&mut self, ctx: &egui::Context) {
        if !self.command_palette_open
            && !self.paste_picker_open
            && !self.shortcut_help_open
            && self.discovery_return_focus.is_none()
        {
            self.discovery_return_focus = ctx.memory(|memory| memory.focused());
        }
    }

    /// Return keyboard ownership after dismissing a discovery surface.
    ///
    /// The input that opened the surface may be gone by now, such as a
    /// Properties field whose drawer closed behind Help. egui keeps a newly
    /// requested focus for a pass even when no widget renders it, which
    /// publishes an accessibility focus without a node and crashes native
    /// AccessKit. The input therefore claims the return while it renders
    /// ([`Self::claim_discovery_focus`]), and an unclaimed return expires after
    /// the following pass; an opener that never claims one, such as a button,
    /// is left unfocused.
    pub(in crate::app) fn restore_discovery_focus(&mut self, ctx: &egui::Context) {
        let Some(id) = self.discovery_return_focus.take() else {
            return;
        };
        if id == egui::Id::new(VIRTUAL_EDITOR_ID) {
            // The editor takes focus from this flag while it renders.
            self.focus_editor_next = true;
        } else {
            self.discovery_focus_restore = Some((id, ctx.cumulative_pass_nr()));
            ctx.request_repaint();
        }
    }

    /// Focuses input `id` if a dismissed discovery surface is returning focus to it.
    ///
    /// Call before adding the input, so the rest of this pass's events reach it.
    ///
    /// # Arguments
    /// - `ui`: UI pass that will create the input.
    /// - `id`: Stable id of that input.
    pub(in crate::app) fn claim_discovery_focus(&mut self, ui: &egui::Ui, id: egui::Id) {
        if self
            .discovery_focus_restore
            .is_some_and(|(pending, _)| pending == id)
            && super::focus_visible_query(ui, id)
        {
            self.discovery_focus_restore = None;
        }
    }

    /// Drops a discovery focus return that no input claimed by the end of the
    /// pass after it was recorded, so it cannot take focus from later input.
    pub(in crate::app) fn expire_discovery_focus(&mut self, ctx: &egui::Context) {
        if self
            .discovery_focus_restore
            .is_some_and(|(_, pass)| ctx.cumulative_pass_nr() > pass)
        {
            self.discovery_focus_restore = None;
        }
    }

    /// Open shortcut help as the sole keyboard-owning discovery surface.
    pub(in crate::app) fn open_shortcut_help(&mut self, ctx: &egui::Context) {
        if self.picker_delete_transition_active() {
            self.set_picker_delete_transition_blocked_status();
            return;
        }
        if self.shortcut_help_open {
            self.shortcut_help_focus_requested = true;
            return;
        }
        self.remember_discovery_focus(ctx);
        self.command_palette_open = false;
        self.close_paste_picker();
        self.shortcut_help_focus_requested = true;
        self.shortcut_help_scroll_to_top = true;
        self.shortcut_help_open = true;
        self.focus_discovery_input(ctx);
    }

    /// Dismiss help and return keyboard ownership to the input that opened it.
    pub(in crate::app) fn close_shortcut_help(&mut self, ctx: &egui::Context) {
        if self.picker_delete_transition_active() {
            self.set_picker_delete_transition_blocked_status();
            return;
        }
        self.shortcut_help_open = false;
        self.shortcut_help_focus_requested = false;
        self.restore_discovery_focus(ctx);
    }

    /// Renders the keyboard shortcut help window.
    pub(crate) fn render_shortcut_help(&mut self, ctx: &egui::Context) {
        if !self.shortcut_help_open {
            return;
        }
        let mut open = self.shortcut_help_open;
        let mut close_requested = false;
        let close_on_escape =
            ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let results_height = (ctx.content_rect().height() - 260.0).clamp(160.0, 360.0);

        egui::Window::new("Keyboard Shortcuts")
            .id(egui::Id::new("Keyboard Shortcuts"))
            .open(&mut open)
            .resizable(false)
            .default_width(HELP_WINDOW_WIDTH)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show_modal(ctx, |ui| {
                ui.set_width(HELP_WINDOW_WIDTH);
                let previous_query = self.shortcut_help_query.clone();
                ui.horizontal(|ui| {
                    let focus_requested = self.shortcut_help_focus_requested
                        && super::focus_visible_query(ui, egui::Id::new("shortcut_help_query"));
                    let response = ui.add_sized(
                        [ui.available_width() - 84.0, ui.spacing().interact_size.y],
                        egui::TextEdit::singleline(&mut self.shortcut_help_query)
                            .id(egui::Id::new("shortcut_help_query"))
                            .muted_hint("Search shortcuts...")
                            .return_key(None),
                    );
                    if focus_requested {
                        // TextEdit may surrender the pre-requested focus to the
                        // toolbar pointer release that opened this window.
                        response.request_focus();
                        self.shortcut_help_focus_requested = false;
                    }
                    if ui
                        .add_enabled(
                            !self.shortcut_help_query.is_empty(),
                            egui::Button::new("Clear"),
                        )
                        .clicked()
                    {
                        self.shortcut_help_query.clear();
                        response.request_focus();
                    }
                });
                let mut scroll = egui::ScrollArea::vertical()
                    .id_salt("shortcut_help_results")
                    .auto_shrink([false, false])
                    .max_height(results_height);
                // egui remembers the offset across closes and restarts, so each
                // open, like each search edit, starts again at the first section.
                let opening = std::mem::take(&mut self.shortcut_help_scroll_to_top);
                if opening || self.shortcut_help_query != previous_query {
                    scroll = scroll.vertical_scroll_offset(0.0);
                }
                scroll.show(ui, |ui| {
                    render_shortcut_sections(ui, &self.shortcut_help_query);
                });
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Esc or F1 to close")
                            .small()
                            .color(COLOR_TEXT_SECONDARY),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        close_requested = ui.button("Close").clicked();
                    });
                });
            });
        if close_on_escape || close_requested || !open {
            self.close_shortcut_help(ctx);
        }
    }
}

/// Whether a shortcut starts a new editor or transfers focus to a query.
fn opens_input_owner(event: &egui::Event) -> bool {
    matches!(
        shortcuts::runtime_shortcut_action(event),
        Some(
            RuntimeShortcutAction::NewPaste
                | RuntimeShortcutAction::FocusSearch
                | RuntimeShortcutAction::ToggleCommandPalette
                | RuntimeShortcutAction::ToggleCommandPaletteLegacy
                | RuntimeShortcutAction::TogglePastePicker
                | RuntimeShortcutAction::ToggleShortcutHelp
        )
    )
}

/// Whether an unmodified Escape press dismisses discovery.
fn discovery_escape(event: &egui::Event) -> bool {
    matches!(event, egui::Event::Key {
        key: egui::Key::Escape,
        pressed: true,
        modifiers,
        ..
    } if modifiers.is_none())
}

/// Width of the help window, wide enough that every description fits on one
/// line beside the widest key label while staying inside the 900 pt minimum
/// app window.
const HELP_WINDOW_WIDTH: f32 = 640.0;
/// Gap between the key and description columns.
const HELP_COLUMN_GAP: f32 = 16.0;
/// Gap between one row's taller cell and the next row.
const HELP_ROW_GAP: f32 = 8.0;
/// Narrowest key column, so a set of short labels keeps help's usual proportions.
const KEY_COLUMN_MIN_WIDTH: f32 = 180.0;
/// Narrowest description column; a key label too wide to leave this much room wraps instead.
const DESCRIPTION_MIN_WIDTH: f32 = 200.0;

/// Renders the help sections that have rows matching `query`.
///
/// Rows are a key column and a description column. The key column is as wide
/// as the widest key label in the platform's whole list, measured with the font
/// it is drawn in, so labels stay on one line at any display scale or zoom
/// while the description column keeps [`DESCRIPTION_MIN_WIDTH`]. Measuring the
/// whole list keeps both columns still while the query filters rows. Cells are
/// top-aligned, so a wrapped cell grows its own row and never reaches the next.
fn render_shortcut_sections(ui: &mut egui::Ui, query: &str) {
    let macos = uses_mac_shortcuts();
    let app_entries = RUNTIME_SHORTCUTS
        .iter()
        .map(|shortcut| shortcut.help())
        .collect::<Vec<_>>();
    let sections = std::iter::once(("App actions", app_entries.as_slice()))
        .chain(
            STATIC_SHORTCUT_SECTIONS
                .iter()
                .map(|section| (section.title, section.entries)),
        )
        .collect::<Vec<_>>();
    let widest_key = sections
        .iter()
        .flat_map(|(_, entries)| shortcut_help_rows(entries, "", macos))
        .map(|row| {
            egui::WidgetText::from(key_text(&row.keys))
                .into_galley(
                    ui,
                    Some(egui::TextWrapMode::Extend),
                    f32::INFINITY,
                    egui::FontSelection::Default,
                )
                .size()
                .x
        })
        .fold(0.0, f32::max);
    let available = ui.available_width();
    // A point of slack covers egui snapping the cell's edges at fractional scales.
    let key_width = (widest_key + 1.0).ceil().clamp(
        KEY_COLUMN_MIN_WIDTH,
        (available - HELP_COLUMN_GAP - DESCRIPTION_MIN_WIDTH).max(KEY_COLUMN_MIN_WIDTH),
    );
    let description_width = (available - key_width - HELP_COLUMN_GAP).max(DESCRIPTION_MIN_WIDTH);
    let mut shown_section = false;
    for (title, entries) in sections {
        let rows = shortcut_help_rows(entries, query, macos);
        if rows.is_empty() {
            continue;
        }
        if shown_section {
            ui.add_space(6.0);
            ui.separator();
        }
        shown_section = true;
        section_title(ui, title);
        ui.scope(|ui| {
            ui.spacing_mut().item_spacing = egui::vec2(HELP_COLUMN_GAP, HELP_ROW_GAP);
            for row in rows {
                ui.horizontal_top(|ui| {
                    shortcut_cell(ui, key_width, key_text(&row.keys));
                    let mut description = egui::text::LayoutJob::default();
                    let mut append = |text: egui::RichText| {
                        text.append_to(
                            &mut description,
                            ui.style(),
                            egui::FontSelection::Default,
                            ui.text_valign(),
                        );
                    };
                    append(egui::RichText::new(row.description).color(COLOR_TEXT_PRIMARY));
                    if !row.also.is_empty() {
                        let also = format!("  also {}", row.also.join(", "));
                        append(egui::RichText::new(also).color(COLOR_TEXT_MUTED));
                    }
                    shortcut_cell(ui, description_width, description);
                });
            }
        });
    }
    if !shown_section {
        ui.label("No matching shortcuts.");
    }
}

/// One help row: an action's primary chord and description, plus chords that also run it.
#[derive(Debug, PartialEq, Eq)]
struct ShortcutHelpRow {
    keys: String,
    description: &'static str,
    also: Vec<String>,
}

/// Builds the help rows for the `entries` that match `query`.
///
/// Adjacent entries with one description are chords for the same action, such
/// as the palette's `Ctrl/Cmd+K` and its `Ctrl/Cmd+Shift+P` alias, so they share
/// the first entry's row, and the row matches when any of its chords does.
///
/// # Arguments
/// - `entries`: One help section's entries, primary chords first.
/// - `query`: Help search text.
/// - `macos`: Whether to spell chords for macOS.
///
/// # Returns
/// Matching rows in entry order, omitting chords the platform lacks.
fn shortcut_help_rows(
    entries: &[ShortcutHelpEntry],
    query: &str,
    macos: bool,
) -> Vec<ShortcutHelpRow> {
    let mut rows: Vec<(ShortcutHelpRow, bool)> = Vec::new();
    for entry in entries {
        let Some(keys) = platform_shortcut_keys(entry.keys, macos) else {
            continue;
        };
        let matched = shortcut_matches(*entry, query);
        match rows.last_mut() {
            Some((row, row_matched)) if row.description == entry.description => {
                row.also.push(keys);
                *row_matched |= matched;
            }
            _ => rows.push((
                ShortcutHelpRow {
                    keys,
                    description: entry.description,
                    also: Vec::new(),
                },
                matched,
            )),
        }
    }
    rows.into_iter()
        .filter_map(|(row, matched)| matched.then_some(row))
        .collect()
}

/// A help row's key label, styled as the key column draws and measures it.
fn key_text(keys: &str) -> egui::RichText {
    egui::RichText::new(keys)
        .monospace()
        .color(COLOR_ACCENT_TEXT)
}

/// Keep each wrapped table cell left aligned within its fixed column width.
fn shortcut_cell(ui: &mut egui::Ui, width: f32, text: impl Into<egui::WidgetText>) {
    ui.allocate_ui_with_layout(
        egui::vec2(width, 0.0),
        egui::Layout::top_down(egui::Align::Min),
        |ui| {
            ui.set_width(width);
            ui.add(egui::Label::new(text).wrap());
        },
    );
}

fn shortcut_matches(entry: ShortcutHelpEntry, query: &str) -> bool {
    let query = query.trim().to_lowercase();
    if entry.description.to_lowercase().contains(&query) {
        return true;
    }
    let compact = |value: &str| {
        value
            .to_lowercase()
            .chars()
            .filter(|ch| !ch.is_whitespace() && *ch != '+')
            .collect::<String>()
    };
    let keys = compact(entry.keys);
    let query = compact(&query);
    keys.contains(&query)
        || keys.replace("ctrl/cmd", "ctrl").contains(&query)
        || keys.replace("ctrl/cmd", "cmd").contains(&query)
}

fn section_title(ui: &mut egui::Ui, title: &'static str) {
    ui.label(egui::RichText::new(title).small().color(COLOR_TEXT_MUTED));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_displays_native_keys_and_hides_unavailable_platform_chords() {
        assert_eq!(
            platform_shortcut_keys("Ctrl/Cmd+Shift+K", true).as_deref(),
            Some("Cmd+Shift+K")
        );
        assert_eq!(
            platform_shortcut_keys("Ctrl/Cmd+Shift+K", false).as_deref(),
            Some("Ctrl+Shift+K")
        );
        let navigation = "Home/End (Win/Linux) or Cmd+Left/Right (macOS)";
        assert_eq!(
            platform_shortcut_keys(navigation, true).as_deref(),
            Some("Cmd+Left/Right")
        );
        assert_eq!(
            platform_shortcut_keys(navigation, false).as_deref(),
            Some("Home/End")
        );
        assert_eq!(
            platform_shortcut_keys("Cmd+Backspace / Ctrl+K (macOS)", true).as_deref(),
            Some("Cmd+Backspace / Ctrl+K")
        );
        assert!(platform_shortcut_keys("Cmd+Backspace / Ctrl+K (macOS)", false).is_none());
    }

    fn all_displayed_shortcut_entries() -> Vec<ShortcutHelpEntry> {
        RUNTIME_SHORTCUTS
            .iter()
            .map(|shortcut| shortcut.help())
            .chain(
                STATIC_SHORTCUT_SECTIONS
                    .iter()
                    .flat_map(|section| section.entries.iter().copied()),
            )
            .collect()
    }

    #[test]
    fn help_search_matches_actions_and_platform_key_spelling() {
        let entry = ShortcutHelpEntry {
            keys: "Ctrl/Cmd+Shift+K",
            description: "Open paste picker",
        };
        for query in ["picker", "Cmd+Shift+K", "Ctrl+Shift+K", "cmd shift k"] {
            assert!(shortcut_matches(entry, query), "{query}");
        }
        assert!(!shortcut_matches(entry, "export"));
    }

    #[test]
    fn help_rows_list_the_palette_alias_on_the_primary_row_for_either_chord() {
        let app_entries = RUNTIME_SHORTCUTS
            .iter()
            .map(|shortcut| shortcut.help())
            .collect::<Vec<_>>();
        for (macos, command) in [(true, "Cmd"), (false, "Ctrl")] {
            let (primary, alias) = (format!("{command}+K"), format!("{command}+Shift+P"));
            let palette_rows = |query: &str| {
                shortcut_help_rows(&app_entries, query, macos)
                    .into_iter()
                    .filter(|row| row.description == "Toggle command palette")
                    .collect::<Vec<_>>()
            };
            for query in ["", "palette", &primary, &alias, "shift p"] {
                assert_eq!(
                    palette_rows(query),
                    [ShortcutHelpRow {
                        keys: primary.clone(),
                        description: "Toggle command palette",
                        also: vec![alias.clone()],
                    }],
                    "macos={macos} query={query:?}"
                );
            }
            assert!(palette_rows("Shift+K").is_empty(), "macos={macos}");
        }
        assert_eq!(
            shortcut_help_rows(&app_entries, "", true).len(),
            app_entries.len() - 1,
            "only the palette alias shares a row"
        );
    }

    #[test]
    fn shortcut_help_entries_exclude_command_palette_queries() {
        for entry in all_displayed_shortcut_entries() {
            let key_label = entry.keys.to_ascii_lowercase();
            assert!(
                !key_label.contains("query") && !key_label.contains("palette query"),
                "keyboard shortcut help must not list non-shortcut command query '{}'",
                entry.keys
            );
        }
    }

    #[test]
    fn shortcut_help_entries_include_all_registered_runtime_shortcuts() {
        let labels = all_displayed_shortcut_entries()
            .into_iter()
            .map(|entry| entry.keys)
            .collect::<Vec<_>>();
        for shortcut in RUNTIME_SHORTCUTS {
            let expected = shortcut.help().keys;
            assert!(
                labels.contains(&expected),
                "missing shortcut help row for {expected}"
            );
        }
    }
}
