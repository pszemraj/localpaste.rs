//! Detached version-history modal rendering.

use super::super::*;
use super::{ModalWindowExt as _, ViewportFitExt as _};
use crate::app::editor::EditorLineIndex;
use crate::app::text_coords::prefix_by_chars;
use crate::app::version_ui::SnapshotSource;
use chrono::{DateTime, Local, TimeZone, Utc};
use eframe::egui::{self, RichText};
use localpaste_core::models::paste::VersionMeta;

const MAX_INLINE_HISTORY_TEXTEDIT_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HistoryPreviewRenderMode {
    InlineTextEdit,
    FastRows,
}

fn history_preview_render_mode(body_len: usize) -> HistoryPreviewRenderMode {
    if body_len > MAX_INLINE_HISTORY_TEXTEDIT_BYTES {
        HistoryPreviewRenderMode::FastRows
    } else {
        HistoryPreviewRenderMode::InlineTextEdit
    }
}

fn format_history_size(len: usize) -> String {
    const KIB: f32 = 1024.0;
    const MIB: f32 = 1024.0 * 1024.0;
    if len < 1024 {
        format!("{len} B")
    } else if len < 1024 * 1024 {
        format!("{:.1} KB", len as f32 / KIB)
    } else {
        format!("{:.1} MB", len as f32 / MIB)
    }
}

/// Relative age such as `3 min ago`, or `None` once a version is a week old.
fn history_relative_age(now: DateTime<Utc>, created_at: DateTime<Utc>) -> Option<String> {
    let elapsed_secs = now.signed_duration_since(created_at).num_seconds().max(0);
    Some(if elapsed_secs < 60 {
        "just now".to_string()
    } else if elapsed_secs < 60 * 60 {
        format!("{} min ago", elapsed_secs / 60)
    } else if elapsed_secs < 24 * 60 * 60 {
        format!("{} hr ago", elapsed_secs / (60 * 60))
    } else if elapsed_secs < 7 * 24 * 60 * 60 {
        format!("{} d ago", elapsed_secs / (24 * 60 * 60))
    } else {
        return None;
    })
}

fn format_history_relative_time(now: DateTime<Utc>, created_at: DateTime<Utc>) -> String {
    history_relative_age(now, created_at).unwrap_or_else(|| {
        created_at
            .with_timezone(&Local)
            .format("%Y-%m-%d")
            .to_string()
    })
}

/// Formats a save time in `timezone` for reading, such as `Oct 10, 2026, 6:12 PM`.
fn format_history_timestamp<Tz>(created_at: DateTime<Utc>, timezone: &Tz) -> String
where
    Tz: TimeZone,
    Tz::Offset: std::fmt::Display,
{
    created_at
        .with_timezone(timezone)
        .format("%b %-d, %Y, %-I:%M %p")
        .to_string()
}

/// Captions a stored snapshot with its age, matching its version row, its save time, and its size.
///
/// The age is left out once the version is a week old, where its row shows a date instead.
fn format_history_snapshot_caption<Tz>(
    now: DateTime<Utc>,
    meta: &VersionMeta,
    timezone: &Tz,
) -> String
where
    Tz: TimeZone,
    Tz::Offset: std::fmt::Display,
{
    let saved_at = format_history_timestamp(meta.created_at, timezone);
    let size = format_history_size(meta.len);
    match history_relative_age(now, meta.created_at) {
        Some(age) => format!("Saved {age} · {saved_at} · {size}"),
        None => format!("Saved {saved_at} · {size}"),
    }
}

fn format_history_row_label(now: DateTime<Utc>, meta: &VersionMeta) -> String {
    let relative = format_history_relative_time(now, meta.created_at);
    let size = format_history_size(meta.len);
    let language = display_language_label(
        meta.language.as_deref(),
        meta.language_is_manual,
        meta.len >= HIGHLIGHT_PLAIN_THRESHOLD,
    );
    format!("{relative} | {size} | {language}")
}

fn history_index_after_arrow_key(
    current_index: usize,
    version_count: usize,
    key: egui::Key,
) -> Option<usize> {
    match key {
        egui::Key::ArrowUp if current_index > 0 => Some(current_index.saturating_sub(1)),
        egui::Key::ArrowDown if current_index < version_count => {
            Some(current_index.saturating_add(1))
        }
        _ => None,
    }
}

fn render_large_history_preview(ui: &mut egui::Ui, text: &str, lines: &EditorLineIndex) {
    let row_height = ui.text_style_height(&egui::TextStyle::Monospace).max(1.0);
    let line_count = lines.line_count();
    let line_digits = line_count.max(1).to_string().len();

    ui.label(
        RichText::new(format!(
            "Large snapshot view optimized for responsiveness; lines render up to {} chars.",
            MAX_RENDER_CHARS_PER_LINE
        ))
        .small()
        .color(COLOR_TEXT_MUTED),
    );
    ui.add_space(6.0);

    egui::ScrollArea::vertical()
        .id_salt("history_snapshot_preview")
        .auto_shrink([false, false])
        .show_rows(ui, row_height, line_count, |ui, range| {
            ui.set_min_width(ui.available_width());
            for line_idx in range {
                let line = lines.line_without_newline(text, line_idx);
                let render_line = prefix_by_chars(line, MAX_RENDER_CHARS_PER_LINE);
                // Each row takes exactly `row_height`, the pitch `show_rows` scrolls by,
                // so the last lines stay reachable.
                let (row_rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), row_height),
                    egui::Sense::hover(),
                );
                let mut row = ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(row_rect)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                row.add_sized(
                    [((line_digits + 2) as f32) * row_height * 0.7, row_height],
                    egui::Label::new(
                        RichText::new(format!(
                            "{:>width$}",
                            line_idx.saturating_add(1),
                            width = line_digits
                        ))
                        .monospace()
                        .color(COLOR_TEXT_MUTED),
                    )
                    .truncate(),
                );
                // `add_sized` would center each line and lose its indentation.
                row.add(egui::Label::new(RichText::new(render_line).monospace()).truncate());
            }
        });
}

fn render_inline_history_preview(ui: &mut egui::Ui, text: &mut String) {
    egui::ScrollArea::vertical()
        .id_salt("history_snapshot_preview")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(text)
                    .font(egui::TextStyle::Monospace)
                    .desired_width(f32::INFINITY)
                    .desired_rows(30)
                    .interactive(false),
            );
        });
}

fn render_history_preview(ui: &mut egui::Ui, text: &mut String, lines: &EditorLineIndex) {
    match history_preview_render_mode(text.len()) {
        HistoryPreviewRenderMode::InlineTextEdit => render_inline_history_preview(ui, text),
        HistoryPreviewRenderMode::FastRows => {
            render_large_history_preview(ui, text.as_str(), lines)
        }
    }
}

impl LocalPasteApp {
    /// Renders the detached history modal for read-only snapshot navigation.
    ///
    /// # Panics
    /// Panics if egui text layout internals fail while shaping modal content.
    pub(crate) fn render_history_modal(&mut self, ctx: &egui::Context) {
        if !self.version_ui.history_modal_open {
            return;
        }
        let Some(selected_id) = self.selected_id.clone() else {
            self.close_history_modal();
            return;
        };

        let mut keep_open = true;
        let mut pending_selected_index: Option<usize> = None;
        let mut pending_refresh = false;
        let mut pending_duplicate = false;
        let mut pending_open_restore_confirm = false;
        if !self.version_ui.history_restore_confirm_open {
            let arrow_key = ctx.input_mut(|input| {
                if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp) {
                    Some(egui::Key::ArrowUp)
                } else if input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown) {
                    Some(egui::Key::ArrowDown)
                } else {
                    None
                }
            });
            if let Some(next_index) = arrow_key.and_then(|key| {
                history_index_after_arrow_key(
                    self.version_ui.history_selected_index,
                    self.version_ui.history_versions.len(),
                    key,
                )
            }) {
                pending_selected_index = Some(next_index);
            }
        }
        let escape_pressed = ctx.input(|input| input.key_pressed(egui::Key::Escape));
        let close_history_on_escape =
            escape_pressed && !self.version_ui.history_restore_confirm_open;
        let close_confirm_on_escape =
            escape_pressed && self.version_ui.history_restore_confirm_open;
        let history_label_now = Utc::now();
        let preview_source = if self.version_ui.history_selected_index == 0 {
            SnapshotSource::WorkingCopy
        } else {
            SnapshotSource::History
        };
        self.sync_snapshot_preview(preview_source);

        egui::Window::new("History")
            .id(egui::Id::new("History"))
            .open(&mut keep_open)
            .fit_to_viewport(ctx, egui::vec2(1080.0, 760.0))
            .show_modal(ctx, |ui| {
                if self.version_ui.history_restore_confirm_open {
                    ui.disable();
                }
                let restore_transition_active = self.restore_transition_active();
                let can_go_newer = self.version_ui.history_selected_index > 0;
                let can_go_older =
                    self.version_ui.history_selected_index < self.version_ui.history_versions.len();

                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(can_go_newer, egui::Button::new("⏴ Newer"))
                        .clicked()
                    {
                        pending_selected_index =
                            Some(self.version_ui.history_selected_index.saturating_sub(1));
                    }
                    if ui
                        .add_enabled(can_go_older, egui::Button::new("Older ⏵"))
                        .clicked()
                    {
                        pending_selected_index =
                            Some(self.version_ui.history_selected_index.saturating_add(1));
                    }
                    ui.separator();
                    if ui.small_button("Refresh").clicked() {
                        pending_refresh = true;
                    }
                    let total = self.version_ui.history_versions.len();
                    ui.label(
                        RichText::new(count_label(total, "stored snapshot", "stored snapshots"))
                            .small()
                            .color(COLOR_TEXT_MUTED),
                    );
                });

                ui.add_space(8.0);
                ui.columns(2, |columns| {
                    let (left_columns, right_columns) = columns.split_at_mut(1);
                    let left = &mut left_columns[0];
                    let right = &mut right_columns[0];

                    left.label(RichText::new("Versions").small().color(COLOR_TEXT_MUTED));
                    left.add_space(4.0);
                    // The version list fills the window's remaining height, so the window
                    // keeps its given size while versions and snapshots load.
                    egui::ScrollArea::vertical()
                        .id_salt("history_versions_list")
                        .auto_shrink([false, false])
                        .show(left, |ui| {
                            let current_selected = self.version_ui.history_selected_index == 0;
                            if super::list_row(ui, current_selected, "Current working copy", "")
                                .clicked()
                            {
                                pending_selected_index = Some(0);
                            }
                            ui.separator();
                            for (idx, meta) in self.version_ui.history_versions.iter().enumerate() {
                                let row_index = idx.saturating_add(1);
                                let selected_row =
                                    self.version_ui.history_selected_index == row_index;
                                let label = format_history_row_label(history_label_now, meta);
                                let response =
                                    ui.push_id(meta.version_id_ms, |ui| {
                                        super::list_row(ui, selected_row, &label, "")
                                    })
                                    .inner
                                    .on_hover_text(
                                        format_history_timestamp(meta.created_at, &Local),
                                    );
                                if super::clicked_list_row(
                                    ui,
                                    response,
                                    super::uniform_list_row_spacing(
                                        ui,
                                        idx,
                                        self.version_ui.history_versions.len(),
                                    ),
                                ) {
                                    pending_selected_index = Some(row_index);
                                }
                            }
                        });

                    right.label(RichText::new("Snapshot").small().color(COLOR_TEXT_MUTED));
                    right.add_space(4.0);
                    let viewing_historical = self.version_ui.history_selected_index > 0;
                    if viewing_historical {
                        if let Some(meta) = self.selected_history_meta() {
                            right.label(
                                RichText::new(format_history_snapshot_caption(
                                    history_label_now,
                                    meta,
                                    &Local,
                                ))
                                .small()
                                .color(COLOR_TEXT_SECONDARY),
                            );
                        }
                    } else {
                        right.label(
                            RichText::new("Current editor contents")
                                .small()
                                .color(COLOR_TEXT_SECONDARY),
                        );
                    }
                    right.add_space(6.0);

                    right.horizontal_wrapped(|ui| {
                        let can_act_on_snapshot = self.version_ui.history_selected_index > 0
                            && self.version_ui.history_snapshot.is_some();
                        let blocked = self.restore_block_reason();
                        if ui
                            .add_enabled(
                                can_act_on_snapshot && blocked.is_none(),
                                egui::Button::new("Restore this version"),
                            )
                            .clicked()
                        {
                            pending_open_restore_confirm = true;
                        }
                        if ui
                            .add_enabled(
                                can_act_on_snapshot && !restore_transition_active,
                                egui::Button::new("Duplicate as New Paste"),
                            )
                            .clicked()
                        {
                            pending_duplicate = true;
                        }
                        if let Some(reason) = blocked {
                            ui.label(RichText::new(reason).small().color(COLOR_TEXT_MUTED));
                        }
                    });
                    right.add_space(8.0);

                    if self.version_ui.history_selected_index > 0
                        && self.version_ui.history_snapshot.is_none()
                    {
                        if self.version_ui.history_loading_snapshot_id.is_some() {
                            right.label(
                                RichText::new("Loading snapshot...")
                                    .small()
                                    .color(COLOR_TEXT_MUTED),
                            );
                        } else {
                            right.label(
                                RichText::new("Select a stored snapshot.")
                                    .small()
                                    .color(COLOR_TEXT_MUTED),
                            );
                        }
                    }

                    let preview = match preview_source {
                        SnapshotSource::WorkingCopy => &mut self.version_ui.active_snapshot,
                        SnapshotSource::History => &mut self.version_ui.history_preview,
                    };
                    render_history_preview(right, &mut preview.text, &preview.lines);
                });
            });

        // A click acts on the displayed snapshot, even if an arrow arrived this frame.
        if pending_duplicate {
            self.duplicate_selected_history_version();
        } else if pending_open_restore_confirm {
            self.open_history_restore_confirm();
        } else if let Some(index) = pending_selected_index {
            self.set_history_selected_index(index);
        }
        if pending_refresh {
            self.request_versions_for_selected();
        }
        if close_history_on_escape {
            keep_open = false;
        }
        if !keep_open {
            self.close_history_modal();
        }

        if self.version_ui.history_restore_confirm_open {
            if close_confirm_on_escape {
                self.version_ui.clear_history_restore_confirm();
            }
            let Some(target) = self.version_ui.history_restore_confirm_target else {
                return;
            };
            egui::Modal::new(egui::Id::new("Confirm restore"))
                    .show(ctx, |ui| {
                        ui.heading("Confirm restore");
                        ui.label(format!("Version {target}"));
                        if let Some(meta) = self.version_ui.history_versions.iter().find(|v| v.version_id_ms == target) {
                            ui.label(format_history_timestamp(meta.created_at, &Local));
                        }
                        ui.set_max_width(360.0);
                        ui.label("Restore the selected text and language? Your current title and tags will stay.");
                        ui.label(format!(
                            "The saved version and any distinct draft go into History. Older snapshots expire beyond your limit of {}.",
                            self.version_history_limit
                        ));
                        if let Some(reason) = self.restore_block_reason() {
                            ui.label(RichText::new(reason).small().color(COLOR_TEXT_MUTED));
                        }
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            if ui.button("Cancel").clicked() {
                                self.version_ui.clear_history_restore_confirm();
                            }
                            if ui
                                .add_enabled(
                                    self.restore_block_reason().is_none(),
                                    egui::Button::new("Restore"),
                                )
                                .clicked()
                            {
                                self.restore_selected_history_version();
                            }
                        });
                    });
        }

        if !self.version_ui.history_modal_open {
            self.close_history_modal();
        }

        if self.selected_id.as_deref() != Some(selected_id.as_str()) {
            self.close_history_modal();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        format_history_relative_time, format_history_row_label, format_history_snapshot_caption,
        history_index_after_arrow_key, history_preview_render_mode, HistoryPreviewRenderMode,
        MAX_INLINE_HISTORY_TEXTEDIT_BYTES,
    };
    use chrono::{Duration, FixedOffset, TimeZone, Utc};
    use eframe::egui;
    use localpaste_core::models::paste::VersionMeta;

    #[test]
    fn history_preview_switches_to_fast_rows_for_large_bodies() {
        assert_eq!(
            history_preview_render_mode(MAX_INLINE_HISTORY_TEXTEDIT_BYTES),
            HistoryPreviewRenderMode::InlineTextEdit
        );
        assert_eq!(
            history_preview_render_mode(MAX_INLINE_HISTORY_TEXTEDIT_BYTES.saturating_add(1)),
            HistoryPreviewRenderMode::FastRows
        );
    }

    #[test]
    fn history_row_label_uses_relative_time_size_and_language() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap();
        let meta = VersionMeta {
            version_id_ms: 1,
            created_at: now - Duration::minutes(14),
            content_hash: "hash".to_string(),
            len: 1234,
            language: Some("rust".to_string()),
            language_is_manual: false,
        };

        assert_eq!(
            format_history_row_label(now, &meta),
            "14 min ago | 1.2 KB | rust"
        );
    }

    #[test]
    fn history_snapshot_caption_reads_like_its_row_in_local_time() {
        let eastern = FixedOffset::west_opt(4 * 60 * 60).unwrap();
        let saved = Utc.with_ymd_and_hms(2026, 10, 10, 22, 12, 11).unwrap();
        let meta = |created_at| VersionMeta {
            version_id_ms: 1_791_670_331_998,
            created_at,
            content_hash: "hash".to_string(),
            len: 705,
            language: Some("rust".to_string()),
            language_is_manual: false,
        };

        assert_eq!(
            format_history_snapshot_caption(saved + Duration::minutes(3), &meta(saved), &eastern),
            "Saved 3 min ago · Oct 10, 2026, 6:12 PM · 705 B"
        );
        let midnight = Utc.with_ymd_and_hms(2026, 10, 1, 4, 5, 0).unwrap();
        assert_eq!(
            format_history_snapshot_caption(saved, &meta(midnight), &eastern),
            "Saved Oct 1, 2026, 12:05 AM · 705 B",
            "week-old versions drop the age, as their rows show a date"
        );
    }

    #[test]
    fn history_relative_time_clamps_future_timestamps_to_just_now() {
        let now = Utc.with_ymd_and_hms(2026, 6, 15, 12, 0, 0).unwrap();

        assert_eq!(
            format_history_relative_time(now, now + Duration::minutes(5)),
            "just now"
        );
    }

    #[test]
    fn history_arrow_navigation_stays_in_bounds() {
        assert_eq!(
            history_index_after_arrow_key(0, 3, egui::Key::ArrowDown),
            Some(1)
        );
        assert_eq!(
            history_index_after_arrow_key(1, 3, egui::Key::ArrowUp),
            Some(0)
        );
        assert_eq!(
            history_index_after_arrow_key(0, 3, egui::Key::ArrowUp),
            None
        );
        assert_eq!(
            history_index_after_arrow_key(3, 3, egui::Key::ArrowDown),
            None
        );
    }
}
