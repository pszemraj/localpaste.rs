//! Current-paste find state and navigation for the virtual editor.

use super::*;

/// Location to reveal in the current search results.
pub(super) enum FindTarget {
    Index(usize),
    Next,
    Previous,
}

impl LocalPasteApp {
    /// Opens the current-paste find bar and focuses its query input.
    pub(super) fn open_editor_find(&mut self) {
        self.editor_find.open = true;
        self.editor_find.focus_requested = true;
        self.rebuild_editor_find_after_option_change();
    }

    /// Closes Find and returns keyboard ownership to the editor, preserving query and selection.
    pub(super) fn close_editor_find(&mut self) {
        self.editor_find.open = false;
        self.editor_find.focus_requested = false;
        self.focus_editor_next = true;
    }

    /// Marks cached current-paste match ranges stale after a buffer replacement.
    pub(super) fn invalidate_editor_find_matches(&mut self) {
        self.editor_find.matches.clear();
        self.editor_find.active_match = None;
        self.editor_find.last_buffer_epoch = None;
        self.editor_find.last_buffer_revision = None;
    }

    /// Reuses the sidebar search query as an in-paste finder when it matches the loaded body.
    pub(super) fn prime_editor_find_from_sidebar_query(&mut self) {
        if !matches!(self.search_scope, SearchScope::All | SearchScope::Body) {
            return;
        }
        let query = self.search_query.trim().to_owned();
        if query.is_empty() {
            return;
        }

        self.prime_body_match(query, env_flag_enabled("LOCALPASTE_SEARCH_CASE_SENSITIVE"));
    }

    /// Settle Find and the caret before replaying input for the loaded paste.
    ///
    /// # Returns
    /// Whether the open supplied its own placement instead of the sidebar default.
    pub(super) fn finish_editor_open(&mut self) -> bool {
        let Some(opening) = self.pending_editor_open.as_mut() else {
            return false;
        };
        if opening.id().is_none() {
            return false;
        }
        if self.selected_id.as_deref() != opening.id()
            || matches!(opening.phase, EditorOpenPhase::Ready(_))
        {
            self.pending_editor_open = None;
            return false;
        }
        let target = opening.target.clone();
        if opening.input_batches.is_empty() {
            self.pending_editor_open = None;
        } else {
            opening.phase = EditorOpenPhase::Ready(self.active_buffer_epoch);
        }
        if matches!(target, EditorOpenTarget::Append(_)) {
            return false;
        }
        self.focus_editor_next = true;
        let EditorOpenTarget::Picker {
            query,
            scope,
            case_sensitive,
            ..
        } = target
        else {
            self.prime_editor_find_from_sidebar_query();
            self.ensure_editor_find_matches_current();
            self.editor_find.focus_requested = false;
            let len = self.virtual_editor_buffer.len_chars();
            self.virtual_editor_state.set_cursor(len, len);
            self.virtual_cursor_reveal = Some(CursorReveal::Minimal);
            return true;
        };
        if !matches!(scope, SearchScope::All | SearchScope::Body) || query.is_empty() {
            return true;
        }

        self.prime_body_match(query, case_sensitive);
        true
    }

    fn prime_body_match(&mut self, query: String, case_sensitive: bool) {
        let matches = find_text_ranges(
            self.active_snapshot().as_str(),
            query.as_str(),
            case_sensitive,
        );
        if matches.is_empty() {
            return;
        }
        self.editor_find = EditorFindState {
            open: true,
            query,
            matches,
            active_match: Some(0),
            case_sensitive,
            focus_requested: false,
            last_buffer_epoch: Some(self.active_buffer_epoch),
            last_buffer_revision: Some(self.active_revision()),
        };
        self.reveal_find_match(0, false);
    }

    /// Replaces the current-paste find query and selects the first matching range.
    pub(super) fn set_editor_find_query(&mut self, query: String) {
        self.update_editor_find(EditorFindUpdate::Query(query));
    }

    /// Toggles case sensitivity for current-paste find and rebuilds matches.
    pub(super) fn set_editor_find_case_sensitive(&mut self, case_sensitive: bool) {
        self.update_editor_find(EditorFindUpdate::CaseSensitive(case_sensitive));
    }

    /// Renders the compact current-paste find row below the editor toolbar.
    pub(super) fn render_editor_find_bar(&mut self, ui: &mut egui::Ui) {
        if !self.editor_find.open {
            return;
        }
        self.ensure_editor_find_matches_current();

        let mut query = self.editor_find.query.clone();
        let mut case_sensitive = self.editor_find.case_sensitive;
        let mut query_changed = false;
        let mut case_changed = false;
        let mut previous_requested = false;
        let mut next_requested = false;
        let find_id = egui::Id::new(EDITOR_FIND_INPUT_ID);
        // The focus filter takes effect after the first focused pass. Escape
        // immediately after opening still needs the previous frame's owner.
        let mut close_requested = ui.memory(|memory| memory.had_focus_last_frame(find_id))
            && ui.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let status = self.editor_find_status_text();
        let mut focus_requested = std::mem::take(&mut self.editor_find.focus_requested);

        ui.scope(|ui| {
            style::apply_compact_editor_row_spacing(ui, 26.0);
            ui.horizontal_wrapped(|ui| {
                self.claim_discovery_focus(ui, find_id);
                let response = ui.add(
                    egui::TextEdit::singleline(&mut query)
                        .id(find_id)
                        .prefix(RichText::new("Find").small().color(COLOR_TEXT_MUTED))
                        .suffix(RichText::new(status).small().color(COLOR_TEXT_MUTED))
                        .event_filter(egui::EventFilter {
                            horizontal_arrows: true,
                            vertical_arrows: true,
                            escape: true,
                            tab: false,
                        })
                        .return_key(None)
                        .desired_width((ui.available_width() * 0.38).clamp(180.0, 420.0))
                        .muted_hint("Search current paste"),
                );
                query_changed |= response.changed();
                if focus_requested || response.has_focus() {
                    ui.input_mut(|input| {
                        close_requested |=
                            input.consume_key(egui::Modifiers::NONE, egui::Key::Escape);
                        previous_requested |=
                            input.consume_key(egui::Modifiers::SHIFT, egui::Key::Enter);
                        next_requested |=
                            input.consume_key(egui::Modifiers::NONE, egui::Key::Enter);
                    });
                }

                previous_requested |= ui.add(editor_find_button("Prev")).clicked();
                next_requested |= ui.add(editor_find_button("Next")).clicked();
                case_changed = ui.checkbox(&mut case_sensitive, "Case").changed();
                focus_requested |= previous_requested || next_requested || case_changed;
                if focus_requested {
                    response.request_focus();
                }
                if ui.add(editor_find_button("Close")).clicked() {
                    close_requested = true;
                }
            });
        });

        // Find actions return focus to the query or, on close, to the
        // outgoing editor. Neither should type into a paste awaiting retry.
        if focus_requested || close_requested {
            if let Some(opening) = &mut self.pending_editor_open {
                if opening.waiting_for_retry() {
                    opening.phase = EditorOpenPhase::Repairing;
                }
            }
        }
        if query_changed {
            self.set_editor_find_query(query);
        }
        if case_changed {
            self.set_editor_find_case_sensitive(case_sensitive);
        }
        if previous_requested {
            self.select_editor_find_match(FindTarget::Previous);
        }
        if next_requested {
            self.select_editor_find_match(FindTarget::Next);
        }
        if close_requested {
            self.close_editor_find();
        }
    }

    fn editor_find_status_text(&self) -> String {
        if self.editor_find.query.is_empty() {
            return "Enter query".to_owned();
        }
        let count = self.editor_find.matches.len();
        if count == 0 {
            return "No matches".to_owned();
        }
        let active = self.editor_find.active_match.unwrap_or(0).min(count - 1);
        format!("{} / {}", active + 1, count)
    }

    fn update_editor_find(&mut self, update: EditorFindUpdate) {
        let changed = match update {
            EditorFindUpdate::Query(query) if self.editor_find.query != query => {
                self.editor_find.query = query;
                true
            }
            EditorFindUpdate::CaseSensitive(case_sensitive)
                if self.editor_find.case_sensitive != case_sensitive =>
            {
                self.editor_find.case_sensitive = case_sensitive;
                true
            }
            _ => false,
        };
        if changed {
            self.rebuild_editor_find_after_option_change();
        }
    }

    fn rebuild_editor_find_after_option_change(&mut self) {
        self.editor_find.active_match = None;
        self.rebuild_editor_find_matches(true);
    }

    /// Rebuilds stale Find matches, revealing a hit in a newly loaded buffer.
    pub(super) fn ensure_editor_find_matches_current(&mut self) {
        if !self.editor_find.open || self.editor_find.query.is_empty() {
            return;
        }
        if self.editor_find.last_buffer_epoch == Some(self.active_buffer_epoch)
            && self.editor_find.last_buffer_revision == Some(self.active_revision())
        {
            return;
        }
        let reveal_match = self.editor_find.last_buffer_epoch != Some(self.active_buffer_epoch);
        self.rebuild_editor_find_matches(false);
        if let Some(index) = self.editor_find.active_match.filter(|_| reveal_match) {
            self.reveal_find_match(index, false);
        }
    }

    fn rebuild_editor_find_matches(&mut self, select_match: bool) {
        let previous_active = self.editor_find.active_match.take();
        self.editor_find.matches.clear();
        self.editor_find.last_buffer_epoch = Some(self.active_buffer_epoch);
        self.editor_find.last_buffer_revision = Some(self.active_revision());

        if self.editor_find.query.is_empty() {
            return;
        }

        let text = self.active_snapshot();
        self.editor_find.matches = find_text_ranges(
            text.as_str(),
            self.editor_find.query.as_str(),
            self.editor_find.case_sensitive,
        );
        if self.editor_find.matches.is_empty() {
            return;
        }

        let active = previous_active
            .filter(|index| *index < self.editor_find.matches.len())
            .unwrap_or_else(|| {
                // Query growth should refine the selected hit rather than start
                // after it (the caret normally sits at the selection's end).
                let cursor = self
                    .virtual_editor_state
                    .selection_range()
                    .map_or_else(|| self.virtual_editor_state.cursor(), |range| range.start);
                self.editor_find
                    .matches
                    .iter()
                    .position(|range| range.start >= cursor)
                    .unwrap_or(0)
            });
        self.editor_find.active_match = Some(active);
        if select_match {
            self.select_editor_find_match(FindTarget::Index(active));
        }
    }

    /// Selects a match by index or moves to an adjacent result with wraparound.
    pub(super) fn select_editor_find_match(&mut self, target: FindTarget) {
        let index = match target {
            FindTarget::Index(index) => index,
            FindTarget::Next | FindTarget::Previous => {
                self.ensure_editor_find_matches_current();
                let count = self.editor_find.matches.len();
                // Edits and pointer moves can invalidate the previous ordinal.
                // Navigate from the current caret or the edge of the selection.
                let cursor = self.virtual_editor_state.cursor();
                let selection = self
                    .virtual_editor_state
                    .selection_range()
                    .unwrap_or(cursor..cursor);
                if matches!(target, FindTarget::Previous) {
                    self.editor_find
                        .matches
                        .iter()
                        .rposition(|range| range.end <= selection.start)
                        .unwrap_or_else(|| count.saturating_sub(1))
                } else {
                    self.editor_find
                        .matches
                        .iter()
                        .position(|range| range.start >= selection.end)
                        .unwrap_or(0)
                }
            }
        };
        self.reveal_find_match(index, true);
    }

    /// Places the caret at a match's end. Only an explicit Find action selects its text.
    fn reveal_find_match(&mut self, index: usize, select: bool) {
        let Some(range) = self.editor_find.matches.get(index).cloned() else {
            return;
        };
        let len = self.virtual_editor_buffer.len_chars();
        let start = range.start.min(len);
        let end = range.end.min(len);
        if start >= end {
            return;
        }
        self.editor_find.active_match = Some(index);
        self.virtual_editor_state
            .set_cursor(if select { start } else { end }, len);
        if select {
            self.virtual_editor_state.move_cursor(end, len, true);
        }
        self.virtual_editor_state.clear_preferred_column();
        self.virtual_cursor_reveal = Some(CursorReveal::Center);
        self.reset_virtual_caret_blink();
    }
}

enum EditorFindUpdate {
    Query(String),
    CaseSensitive(bool),
}

fn find_text_ranges(text: &str, query: &str, case_sensitive: bool) -> Vec<Range<usize>> {
    let mut byte_offset = 0;
    let mut char_offset = 0;
    crate::text_search::search_match_ranges(text, query, case_sensitive)
        .map(|range| {
            char_offset += text[byte_offset..range.start].chars().count();
            let start = char_offset;
            char_offset += text[range.clone()].chars().count();
            byte_offset = range.end;
            start..char_offset
        })
        .collect()
}

fn editor_find_button(label: impl Into<egui::WidgetText>) -> egui::Button<'static> {
    egui::Button::new(label)
        .small()
        .sense(non_focusable_click_sense())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_text_ranges_returns_char_offsets_for_unicode_text() {
        let matches = find_text_ranges("aé needle\né needle", "needle", false);
        assert_eq!(matches, vec![3..9, 12..18]);
        for (text, query, expected) in [
            ("é İ İ", "i\u{307}", vec![2..3, 4..5]),
            ("i\u{307} İ", "İ", vec![0..2, 3..4]),
            ("İ İ", "\u{307}", vec![0..1, 2..3]),
            ("ΟΣ ΟΣ", "ος", vec![0..2, 3..5]),
            ("İ K k K", "k", vec![4..5, 6..7]),
        ] {
            assert_eq!(
                find_text_ranges(text, query, false),
                expected,
                "{text} / {query}"
            );
        }
    }

    #[test]
    fn find_text_ranges_honors_case_sensitive_mode() {
        assert_eq!(
            find_text_ranges("Needle needle", "needle", false),
            vec![0..6, 7..13]
        );
        assert_eq!(
            find_text_ranges("Needle needle", "needle", true),
            vec![7..13]
        );
    }
}
