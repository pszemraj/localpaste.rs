//! Command palette rendering and quick actions.

use super::super::shortcuts::{runtime_shortcut_label, RuntimeShortcutAction};
use super::super::*;
use super::ModalWindowExt as _;
use crate::backend::CoreCmd;
use eframe::egui;

/// Executable actions exposed by the command palette.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CommandPaletteAction {
    NewPaste,
    PasteAsNew,
    DeleteSelected,
    SaveNow,
    SaveMetadata,
    OpenDiffModal,
    OpenHistoryModal,
    FocusSearch,
    ToggleProperties,
    RefreshList,
    Export,
    BackupDatabase,
    OpenBackupLocation,
    Duplicate,
    Copy,
    CopyLink,
    Find,
    PastePicker,
    OpenPaste(String),
    DeletePaste(String),
    CopyPasteRaw(String),
    CopyPasteFenced(String),
}

/// Display row for command actions in the palette command section.
#[derive(Clone, Debug)]
pub(crate) struct CommandPaletteItem {
    pub(crate) label: String,
    pub(crate) hint: String,
    pub(crate) action: CommandPaletteAction,
}

impl LocalPasteApp {
    /// Render commands without interleaving paste search results.
    ///
    /// # Panics
    /// Panics if egui text layout fails while shaping rows.
    pub(crate) fn render_command_palette(&mut self, ctx: &egui::Context) {
        if !self.command_palette_open {
            return;
        }
        let mut pending = None;
        egui::Window::new("Command Palette")
            .id(egui::Id::new("command_palette_modal"))
            .resizable(false)
            .default_width(680.0)
            .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 60.0))
            .show_modal(ctx, |ui| {
                super::focus_visible_query(ui, egui::Id::new(COMMAND_PALETTE_INPUT_ID));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.command_palette_query)
                        .id(egui::Id::new(COMMAND_PALETTE_INPUT_ID))
                        .event_filter(egui::EventFilter {
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: true,
                            tab: false,
                        })
                        .return_key(None)
                        .desired_width(f32::INFINITY)
                        .muted_hint("Search commands..."),
                );
                let previous = self
                    .command_palette_highlight
                    .take()
                    .filter(|(query, _)| *query == self.command_palette_query);
                if response.changed() {
                    self.command_palette_selected = 0;
                }
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
                {
                    self.command_palette_open = false;
                    self.restore_discovery_focus(ctx);
                    return;
                }
                let actions = self.command_palette_actions();
                if actions.is_empty() {
                    ui.label("No matching commands");
                    return;
                }
                // A body load can insert Duplicate above the highlighted command.
                // Keep keyboard activation tied to the command the user saw.
                let retained = previous
                    .as_ref()
                    .and_then(|(_, action)| actions.iter().position(|item| &item.action == action));
                if let Some(index) = retained {
                    self.command_palette_selected = index;
                }
                let down = ui.input_mut(|input| {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)
                });
                let up = ui.input_mut(|input| {
                    input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)
                });
                if down {
                    self.command_palette_selected += 1;
                }
                if up {
                    self.command_palette_selected = self.command_palette_selected.saturating_sub(1);
                }
                self.command_palette_selected =
                    self.command_palette_selected.min(actions.len() - 1);
                let highlighted = actions[self.command_palette_selected].action.clone();
                if ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Enter))
                    && (previous.is_none() || retained.is_some() || down || up)
                {
                    pending = Some(highlighted.clone());
                }
                self.command_palette_highlight =
                    Some((self.command_palette_query.clone(), highlighted));
                egui::ScrollArea::vertical()
                    .max_height(400.0)
                    .show(ui, |ui| {
                        for (index, item) in actions.iter().enumerate() {
                            let selected = index == self.command_palette_selected;
                            let row = ui
                                .push_id(&item.label, |ui| {
                                    super::list_row(ui, selected, &item.label, &item.hint)
                                })
                                .inner;
                            if selected
                                && (down || up || response.changed() || response.gained_focus())
                            {
                                row.scroll_to_me(None);
                            }
                            if super::clicked_list_row(
                                ui,
                                row,
                                super::uniform_list_row_spacing(ui, index, actions.len()),
                            ) {
                                pending = Some(item.action.clone());
                            }
                        }
                    });
            });
        if let Some(action) = pending {
            self.execute_command_palette_action(ctx, action);
        }
    }

    /// Execute a command or a paste-picker row action using the normal app workflow.
    ///
    /// # Arguments
    /// - `ctx`: Context for clipboard requests.
    /// - `action`: Selected command or result action.
    pub(super) fn execute_command_palette_action(
        &mut self,
        ctx: &egui::Context,
        action: CommandPaletteAction,
    ) {
        if self.mutation_shortcut_block_reason().is_some()
            && matches!(
                action,
                CommandPaletteAction::NewPaste
                    | CommandPaletteAction::PasteAsNew
                    | CommandPaletteAction::Duplicate
                    | CommandPaletteAction::DeleteSelected
                    | CommandPaletteAction::DeletePaste(_)
            )
        {
            self.set_mutation_shortcut_blocked_status();
            return;
        }
        // These actions intentionally move focus into a different workflow.
        let restore_focus = !matches!(
            action,
            CommandPaletteAction::Find
                | CommandPaletteAction::FocusSearch
                | CommandPaletteAction::PastePicker
                | CommandPaletteAction::NewPaste
                | CommandPaletteAction::Duplicate
                | CommandPaletteAction::PasteAsNew
                | CommandPaletteAction::OpenPaste(_)
                | CommandPaletteAction::DeleteSelected
                | CommandPaletteAction::DeletePaste(_)
                | CommandPaletteAction::OpenDiffModal
                | CommandPaletteAction::OpenHistoryModal
        );
        match action {
            CommandPaletteAction::BackupDatabase => {
                self.request_database_backup();
                self.command_palette_open = false;
            }
            CommandPaletteAction::OpenBackupLocation => {
                self.open_backup_location();
                self.command_palette_open = false;
            }
            CommandPaletteAction::Export => {
                self.export_selected_paste();
                self.command_palette_open = false;
            }
            CommandPaletteAction::Duplicate => {
                // Selection changes clear the buffer before its body arrives.
                // A command chosen during that gap must not duplicate the placeholder.
                if !self.can_duplicate_selected() {
                    self.set_status("Load a paste before duplicating it.");
                    return;
                }
                self.create_new_paste_with_content(self.draft_for_storage().to_string());
                self.command_palette_open = false;
            }
            CommandPaletteAction::Copy => {
                if let Some(id) = self.selected_id.clone() {
                    self.queue_palette_copy(id, false);
                }
                self.command_palette_open = false;
            }
            CommandPaletteAction::CopyLink => {
                self.copy_selected_link();
                self.command_palette_open = false;
            }
            CommandPaletteAction::Find => {
                self.open_editor_find();
                self.command_palette_open = false;
            }
            CommandPaletteAction::PastePicker => {
                self.open_paste_picker();
            }
            CommandPaletteAction::NewPaste => {
                self.create_new_paste();
                self.command_palette_open = false;
            }
            CommandPaletteAction::PasteAsNew => {
                self.request_paste_as_new(ctx);
                self.command_palette_open = false;
            }
            CommandPaletteAction::DeleteSelected => {
                self.request_selected_delete();
                self.command_palette_open = false;
            }
            CommandPaletteAction::SaveNow => {
                self.save_current_draft();
                self.command_palette_open = false;
            }
            CommandPaletteAction::SaveMetadata => {
                self.save_metadata_now();
                self.command_palette_open = false;
            }
            CommandPaletteAction::OpenDiffModal => {
                self.open_diff_modal();
                self.command_palette_open = false;
            }
            CommandPaletteAction::OpenHistoryModal => {
                self.open_history_modal();
                self.command_palette_open = false;
            }
            CommandPaletteAction::FocusSearch => {
                self.search_focus_requested = true;
                self.command_palette_open = false;
            }
            CommandPaletteAction::ToggleProperties => {
                self.properties_drawer_open = !self.properties_drawer_open;
                self.command_palette_open = false;
            }
            CommandPaletteAction::RefreshList => {
                self.request_refresh();
                self.command_palette_open = false;
            }
            CommandPaletteAction::OpenPaste(id) => {
                self.open_palette_selection(id);
            }
            CommandPaletteAction::DeletePaste(id) => {
                self.send_palette_delete(ctx, id);
            }
            CommandPaletteAction::CopyPasteRaw(id) => {
                self.queue_palette_copy(id, false);
            }
            CommandPaletteAction::CopyPasteFenced(id) => {
                self.queue_palette_copy(id, true);
            }
        }
        if !self.command_palette_open && !self.paste_picker_open && !self.shortcut_help_open {
            if restore_focus {
                self.restore_discovery_focus(ctx);
            } else {
                self.discovery_return_focus = None;
            }
        }
    }

    /// Build the executable command rows matching the current command query.
    ///
    /// # Returns
    /// Commands available for the current selection, filtered by label and hint.
    pub(in crate::app) fn command_palette_actions(&self) -> Vec<CommandPaletteItem> {
        let query = self.command_palette_query.trim().to_ascii_lowercase();
        let mut items = Vec::new();

        items.push(CommandPaletteItem {
            label: "New paste".to_string(),
            hint: runtime_shortcut_label(RuntimeShortcutAction::NewPaste),
            action: CommandPaletteAction::NewPaste,
        });
        items.push(CommandPaletteItem {
            label: "Paste as new paste".to_string(),
            hint: String::new(),
            action: CommandPaletteAction::PasteAsNew,
        });
        items.push(CommandPaletteItem {
            label: "Open paste picker".into(),
            hint: runtime_shortcut_label(RuntimeShortcutAction::TogglePastePicker),
            action: CommandPaletteAction::PastePicker,
        });
        if self.selected_id.is_some() {
            for (label, action) in [
                ("Export paste", CommandPaletteAction::Export),
                ("Copy paste", CommandPaletteAction::Copy),
                ("Copy link", CommandPaletteAction::CopyLink),
                ("Find in paste", CommandPaletteAction::Find),
            ] {
                if self.server.is_none() && matches!(action, CommandPaletteAction::CopyLink) {
                    continue;
                }
                items.push(CommandPaletteItem {
                    label: label.into(),
                    hint: String::new(),
                    action,
                });
            }
            if self.can_duplicate_selected() {
                items.push(CommandPaletteItem {
                    label: "Duplicate paste".into(),
                    hint: String::new(),
                    action: CommandPaletteAction::Duplicate,
                });
            }
            items.push(CommandPaletteItem {
                label: "Delete selected".to_string(),
                hint: runtime_shortcut_label(RuntimeShortcutAction::DeleteSelected),
                action: CommandPaletteAction::DeleteSelected,
            });
            items.push(CommandPaletteItem {
                label: "Save now".to_string(),
                hint: runtime_shortcut_label(RuntimeShortcutAction::Save),
                action: CommandPaletteAction::SaveNow,
            });
            items.push(CommandPaletteItem {
                label: "Save metadata".to_string(),
                hint: "title, language, tags".to_string(),
                action: CommandPaletteAction::SaveMetadata,
            });
            items.push(CommandPaletteItem {
                label: "Compare with another paste".to_string(),
                hint: "line diff".to_string(),
                action: CommandPaletteAction::OpenDiffModal,
            });
            items.push(CommandPaletteItem {
                label: "Version history".to_string(),
                hint: "browse snapshots".to_string(),
                action: CommandPaletteAction::OpenHistoryModal,
            });
        }
        items.push(CommandPaletteItem {
            label: "Focus sidebar search".to_string(),
            hint: runtime_shortcut_label(RuntimeShortcutAction::FocusSearch),
            action: CommandPaletteAction::FocusSearch,
        });
        items.push(CommandPaletteItem {
            label: "Toggle properties".to_string(),
            hint: runtime_shortcut_label(RuntimeShortcutAction::ToggleProperties),
            action: CommandPaletteAction::ToggleProperties,
        });
        items.push(CommandPaletteItem {
            label: "Refresh list".to_string(),
            hint: "reload from the database".to_string(),
            action: CommandPaletteAction::RefreshList,
        });

        for (label, action) in [
            ("Backup database", CommandPaletteAction::BackupDatabase),
            (
                "Open backup location",
                CommandPaletteAction::OpenBackupLocation,
            ),
        ] {
            items.push(CommandPaletteItem {
                label: label.into(),
                hint: String::new(),
                action,
            });
        }

        if query.is_empty() {
            return items;
        }
        items
            .into_iter()
            .filter(|item| {
                let haystack = format!(
                    "{} {}",
                    item.label.to_ascii_lowercase(),
                    item.hint.to_ascii_lowercase()
                );
                haystack.contains(query.as_str())
            })
            .collect()
    }

    /// Whether the selected body has arrived and its editor draft can be duplicated.
    fn can_duplicate_selected(&self) -> bool {
        self.selected_paste
            .as_ref()
            .is_some_and(|paste| self.selected_id.as_deref() == Some(paste.id.as_str()))
    }

    /// Copies a picker result without changing the editor selection.
    ///
    /// # Arguments
    /// - `id`: Paste id targeted by the copy action.
    /// - `fenced`: When `true`, copy as fenced Markdown code block.
    pub(crate) fn queue_palette_copy(&mut self, id: String, fenced: bool) {
        let action = if fenced {
            PaletteCopyAction::Fenced(id.clone())
        } else {
            PaletteCopyAction::Raw(id.clone())
        };

        if self.selected_id.as_deref() == Some(id.as_str()) && self.selected_paste.is_some() {
            let language = self.edit_language.clone().or_else(|| {
                self.selected_paste
                    .as_ref()
                    .and_then(|paste| paste.language.clone())
            });
            self.complete_palette_copy(action, self.active_snapshot(), language);
            return;
        }

        self.palette_copy_request_id = self.palette_copy_request_id.wrapping_add(1);
        self.pending_copy_action = Some(action);
        if !self.dispatch_backend_cmd(CoreCmd::GetPasteForCopy {
            id,
            request_id: self.palette_copy_request_id,
        }) {
            self.pending_copy_action = None;
            self.notify("Load paste for copy failed: backend unavailable.", None);
            return;
        }
        self.set_status("Loading paste for copy...");
    }

    /// Applies a detached picker-copy response when it matches the latest copy request.
    ///
    /// # Arguments
    /// - `paste`: Detached snapshot returned by the backend.
    /// - `request_id`: Identity of the copy request that produced this snapshot.
    pub(crate) fn apply_palette_copy_loaded(&mut self, paste: Paste, request_id: u64) {
        let Some(action) = self.take_pending_palette_copy_for(paste.id.as_str(), request_id) else {
            return;
        };
        self.complete_palette_copy(action, paste.content, paste.language);
    }

    /// Clears the latest picker-copy request when its target no longer exists.
    ///
    /// # Arguments
    /// - `id`: Paste id whose detached load found no row.
    /// - `request_id`: Identity of the copy request whose target is missing.
    pub(crate) fn apply_palette_copy_missing(&mut self, id: String, request_id: u64) {
        if self
            .take_pending_palette_copy_for(id.as_str(), request_id)
            .is_some()
        {
            self.notify("Paste is no longer available to copy.", None);
        }
    }

    /// Clears the latest picker-copy request when its detached load fails.
    ///
    /// # Arguments
    /// - `id`: Paste id whose copy load failed.
    /// - `request_id`: Identity of the copy request that failed.
    /// - `message`: Backend failure text displayed for the current copy request.
    pub(crate) fn apply_palette_copy_load_failed(
        &mut self,
        id: String,
        request_id: u64,
        message: String,
    ) {
        if self
            .take_pending_palette_copy_for(id.as_str(), request_id)
            .is_some()
        {
            self.notify(message, None);
        }
    }

    /// Clears a picker-copy request when its target is deleted before the response arrives.
    pub(crate) fn clear_pending_palette_copy_for(&mut self, id: &str) {
        let _ = self.take_pending_palette_copy_for(id, self.palette_copy_request_id);
    }

    fn complete_palette_copy(
        &mut self,
        action: PaletteCopyAction,
        content: String,
        language: Option<String>,
    ) {
        match action {
            PaletteCopyAction::Raw(_) => {
                self.queue_clipboard_text(content);
                self.set_status("Copied paste content.");
            }
            PaletteCopyAction::Fenced(_) => {
                self.queue_clipboard_text(super::super::util::format_fenced_code_block(
                    content.as_str(),
                    language.as_deref(),
                ));
                self.set_status("Copied fenced code block.");
            }
        }
    }

    fn take_pending_palette_copy_for(
        &mut self,
        id: &str,
        request_id: u64,
    ) -> Option<PaletteCopyAction> {
        if request_id != self.palette_copy_request_id {
            return None;
        }
        let matches = matches!(
            self.pending_copy_action.as_ref(),
            Some(PaletteCopyAction::Raw(action_id) | PaletteCopyAction::Fenced(action_id))
                if action_id == id
        );
        matches.then(|| self.pending_copy_action.take()).flatten()
    }

    /// Deletes a picker result while retaining a safe keyboard destination.
    ///
    /// # Arguments
    /// - `ctx`: Context used to restore the originating input's focus.
    /// - `id`: Paste being deleted.
    pub(crate) fn send_palette_delete(&mut self, ctx: &egui::Context, id: String) {
        if self.selected_delete_transition_active() {
            self.set_selected_delete_transition_blocked_status();
            return;
        }
        let deleting_selected = self.selected_id.as_deref() == Some(id.as_str());
        if self.send_delete_paste(id) {
            if deleting_selected {
                // The editor is about to be removed asynchronously. Keep typing in
                // the picker rather than accepting edits into that doomed buffer.
                self.focus_editor_next = false;
                ctx.memory_mut(|memory| memory.request_focus(egui::Id::new(PASTE_PICKER_INPUT_ID)));
            } else {
                self.close_paste_picker();
                if self.discovery_return_focus.is_some() {
                    self.restore_discovery_focus(ctx);
                } else {
                    self.focus_editor_next = self.selected_paste.is_some();
                }
            }
        }
    }

    /// Opens the selected palette result in the main editor view.
    pub(crate) fn open_palette_selection(&mut self, id: String) {
        if self.selected_delete_transition_active() {
            self.set_selected_delete_transition_blocked_status();
            return;
        }
        // The selected target can still be loading or between replay
        // frames. Reselection must not clear its caret or remaining input.
        if self.selected_id.as_deref() == Some(&id)
            && self.has_queued_editor_input()
            && self
                .pending_editor_open
                .as_ref()
                .and_then(PendingEditorOpen::id)
                == Some(&id)
        {
            self.close_paste_picker();
            return;
        }
        if self.select_paste(id.clone()) {
            if !self.has_queued_editor_input() {
                self.pending_editor_open = Some(PendingEditorOpen::new(
                    EditorOpenTarget::Picker {
                        id: id.clone(),
                        query: self.paste_picker_query.trim().to_owned(),
                        scope: self.paste_picker_scope,
                        case_sensitive: env_flag_enabled("LOCALPASTE_SEARCH_CASE_SENSITIVE"),
                    },
                    Vec::new(),
                ));
            }
            self.pending_picker_selection_pin = self
                .pending_selection_id
                .as_ref()
                .filter(|pending| *pending == &id)
                .cloned();
            if self.selected_id.as_deref() == Some(id.as_str()) && self.selected_paste.is_some() {
                self.finish_editor_open();
            }
            // Keep the loaded document pinned while prerequisite saves defer
            // target acquisition; successful selection transfers the pin.
            self.picker_selection_pin = self.selected_id.clone().or(Some(id));
            self.close_paste_picker();
        }
    }
}
