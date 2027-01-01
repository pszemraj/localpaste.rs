//! Bottom status bar rendering for save state and server metadata.

use super::super::*;
use eframe::egui;

impl LocalPasteApp {
    /// A metadata draft is just as unsaved as an edited body.
    ///
    /// # Returns
    /// The combined save state of the body and metadata.
    pub(in crate::app) fn draft_status(&self) -> SaveStatus {
        if self.save_status == SaveStatus::Dirty
            || (self.metadata_dirty && !self.metadata_save_in_flight)
        {
            SaveStatus::Dirty
        } else if self.save_in_flight || self.metadata_save_in_flight {
            SaveStatus::Saving
        } else {
            self.save_status
        }
    }

    fn render_draft_actions(&mut self, ui: &mut egui::Ui) {
        if self.draft_status() == SaveStatus::Saved {
            self.save_failed = false;
        }
        if self.selected_paste.is_none()
            || self.keyboard_overlay_open()
            || self.has_queued_editor_input()
        {
            self.confirmation = None;
            return;
        }
        let discardable = self.save_failed && !self.save_in_flight && !self.metadata_save_in_flight;
        if let Some((epoch, action)) = self.confirmation {
            if epoch != self.active_buffer_epoch
                || ui.input(|i| i.key_pressed(egui::Key::Escape))
                || (action == DraftAction::Discard && !discardable)
            {
                self.confirmation = None;
                return;
            }
            let label = match action {
                DraftAction::Delete => "Delete paste",
                DraftAction::Discard => "Discard unsaved edits",
            };
            ui.label(format!(
                "{label} “{}”?",
                self.edit_name.chars().take(36).collect::<String>()
            ));
            if ui.button("Cancel").clicked() {
                self.confirmation = None;
            } else if ui.button(label).clicked() {
                self.confirmation = None;
                match action {
                    DraftAction::Delete => self.delete_selected(),
                    DraftAction::Discard => {
                        if let Some(saved) = self.selected_paste.clone() {
                            self.clear_pending_selection_request();
                            self.select_loaded_paste(saved);
                            self.set_status("Discarded unsaved edits.");
                        }
                    }
                }
            }
        } else if discardable && ui.button("Discard edits…").clicked() {
            self.confirmation = Some((self.active_buffer_epoch, DraftAction::Discard));
        }
    }

    /// Renders the bottom status bar with save state and API metadata.
    pub(crate) fn render_status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status")
            .resizable(false)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let mut has_primary_item = false;
                    if self.creating_editor() {
                        let label = if self.creation_in_flight() {
                            "Creating paste…"
                        } else {
                            "New paste failed. Save to retry or Escape to discard."
                        };
                        ui.label(egui::RichText::new(label).color(egui::Color32::YELLOW));
                        has_primary_item = true;
                    } else if self.selected_id.is_none()
                        && self
                            .pending_editor_open
                            .as_ref()
                            .is_some_and(PendingEditorOpen::waiting_for_retry)
                    {
                        ui.label(
                            egui::RichText::new(
                                "Paste unavailable. Save to retry or Escape to discard.",
                            )
                            .color(egui::Color32::YELLOW),
                        );
                        has_primary_item = true;
                    } else if self.selected_id.is_some() {
                        let (label, color) = match self.draft_status() {
                            SaveStatus::Saved => ("Saved", COLOR_TEXT_SECONDARY),
                            SaveStatus::Dirty => ("Unsaved", egui::Color32::YELLOW),
                            SaveStatus::Saving => ("Saving...", COLOR_TEXT_MUTED),
                        };
                        ui.label(egui::RichText::new(label).color(color));
                        self.render_draft_actions(ui);
                        has_primary_item = true;
                    }
                    if !self.backend_recovery_text.is_empty() {
                        if has_primary_item {
                            ui.separator();
                        }
                        if ui.button("Copy queued text").on_hover_text(
                            "Copy the text typed or pasted before the database worker stopped. Corrections and cursor movements are omitted.",
                        ).clicked() {
                            self.backend_recovery_copied = true;
                            self.queue_clipboard_text(self.backend_recovery_text.clone());
                            self.flush_clipboard_output(ui.ctx());
                            self.set_status("Copied queued text. Paste it somewhere safe before restarting.");
                        }
                        has_primary_item = true;
                    }
                    if let Some(status) = &self.status {
                        if has_primary_item {
                            ui.separator();
                        }
                        // Failures and warnings keep the attention color; routine
                        // confirmations and progress read as ordinary status text.
                        let color = if status.alert {
                            egui::Color32::YELLOW
                        } else {
                            COLOR_TEXT_SECONDARY
                        };
                        ui.label(egui::RichText::new(&status.text).color(color));
                        has_primary_item = true;
                    }
                    if has_primary_item {
                        ui.separator();
                    }
                    ui.label(egui::RichText::new("DB:").small().color(COLOR_TEXT_MUTED));
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(&self.db_path)
                                .small()
                                .monospace()
                                .color(COLOR_TEXT_SECONDARY),
                        )
                        .truncate(),
                    );
                });
                // Keep API metadata on its own row so long DB paths and status text
                // cannot starve/right-clip the endpoint label at narrow widths.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let api_label = match &self.server {
                        Some(server) if server.used_fallback() => {
                            format!("API: http://{} (auto)", server.addr())
                        }
                        Some(server) => format!("API: http://{}", server.addr()),
                        None => "API unavailable · local editing only".into(),
                    };
                    ui.label(
                        egui::RichText::new(api_label)
                            .small()
                            .color(COLOR_TEXT_SECONDARY),
                    );
                    if self.selected_id.is_some() {
                        ui.separator();
                        ui.label(
                            egui::RichText::new(count_label(
                                self.active_text_chars(),
                                "char",
                                "chars",
                            ))
                            .small()
                            .color(COLOR_TEXT_MUTED),
                        );
                    }
                });
            });
    }
}
