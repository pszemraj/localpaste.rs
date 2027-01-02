//! Virtual editor operations for selection and cursor/navigation behavior.

use super::virtual_editor::{
    VirtualEditorHistory, VirtualEditorState, VirtualGalleyCache, WrapBoundaryAffinity,
    WrapLayoutCache,
};
use super::{is_editor_word_char, next_virtual_click_count, LocalPasteApp};
use eframe::egui;
use std::ops::Range;
use std::time::Instant;

impl LocalPasteApp {
    /// Completes a forward target across CRLF, treating it as one line terminator.
    ///
    /// # Arguments
    /// - `cursor`: Current character index.
    /// - `target`: Requested forward position within the buffer.
    ///
    /// # Returns
    /// The target past the complete line ending, before render-extent clamping.
    pub(super) fn complete_virtual_forward_target(&self, cursor: usize, target: usize) -> usize {
        if target > cursor
            && target < self.virtual_editor_buffer.len_chars()
            && self.virtual_editor_buffer.rope().char(target - 1) == '\r'
            && self.virtual_editor_buffer.rope().char(target) == '\n'
        {
            target + 1
        } else {
            target
        }
    }

    /// Clamps the active cursor after layout changes that shorten renderable line spans.
    ///
    /// # Returns
    /// `true` when the cursor was adjusted.
    pub(super) fn clamp_virtual_cursor_state_for_render(&mut self) -> bool {
        let cursor = self.virtual_editor_state.cursor();
        let clamped = self.clamp_virtual_cursor_for_render(cursor);
        if clamped == cursor {
            return false;
        }
        self.virtual_editor_state
            .set_cursor(clamped, self.virtual_editor_buffer.len_chars());
        true
    }

    /// Returns the renderable char count for a line, honoring layout cache truncation.
    ///
    /// # Returns
    /// Renderable character count for `line`.
    pub(super) fn virtual_line_render_chars(&self, line: usize) -> usize {
        let full_chars = self.virtual_editor_buffer.line_len_chars(line);
        let cached_chars = self.virtual_layout.line_chars(line);
        if cached_chars == 0 {
            full_chars
        } else {
            cached_chars.min(full_chars)
        }
    }

    fn virtual_line_render_boundary(&self, idx: usize) -> (usize, bool) {
        let line = self.virtual_editor_buffer.char_to_line_col(idx).0;
        let render_chars = self.virtual_line_render_chars(line);
        let render_end = self
            .virtual_editor_buffer
            .line_col_to_char(line, render_chars);
        (
            render_end,
            render_chars < self.virtual_editor_buffer.line_len_chars(line),
        )
    }

    /// Clamps a global cursor index to the currently renderable portion of its line.
    ///
    /// # Returns
    /// A cursor index guaranteed to land within buffer bounds and rendered line extent.
    pub(super) fn clamp_virtual_cursor_for_render(&self, char_index: usize) -> usize {
        let clamped = char_index.min(self.virtual_editor_buffer.len_chars());
        let line = self.virtual_editor_buffer.char_to_line_col(clamped).0;
        let render_chars = self.virtual_line_render_chars(line);
        // char_to_line_col already clips columns inside CRLF to the line end.
        // Compare absolute positions so that clipping cannot hide an invalid index.
        clamped.min(
            self.virtual_editor_buffer
                .line_col_to_char(line, render_chars),
        )
    }

    fn virtual_cursor_line_row(
        &self,
        cursor: usize,
        boundary_affinity: WrapBoundaryAffinity,
    ) -> (usize, usize) {
        let (line, column) = self.virtual_editor_buffer.char_to_line_col(cursor);
        let row = self
            .virtual_layout
            .line_row_for_char(line, column, boundary_affinity);
        (line, row)
    }

    /// Returns the global visual-row index containing `cursor`.
    ///
    /// # Returns
    /// Zero-based visual-row index in the current wrapped layout.
    ///
    /// # Panics
    /// This helper does not intentionally panic.
    pub(super) fn virtual_cursor_row_index(&self, cursor: usize) -> usize {
        let (line, row_in_line) = self
            .virtual_cursor_line_row(cursor, self.virtual_editor_state.wrap_boundary_affinity());
        self.virtual_layout.line_start_row(line) + row_in_line
    }

    /// Resets virtual editor buffer/state/caches to match a fresh text snapshot.
    pub(super) fn reset_virtual_editor(&mut self, text: &str) {
        self.virtual_editor_buffer.reset(text);
        self.virtual_editor_state = VirtualEditorState::default();
        self.virtual_editor_history = VirtualEditorHistory::default();
        self.virtual_layout = WrapLayoutCache::default();
        self.virtual_galley_cache = VirtualGalleyCache::default();
        self.virtual_line_scratch.clear();
        self.reset_virtual_caret_blink();
        self.highlight_edit_hint = None;
        self.virtual_drag_active = false;
        self.virtual_pointer_press_modifiers = None;
        // The scroll area retains its state across paste selection changes.
        self.virtual_pending_scroll_offset_y = Some(0.0);
        self.virtual_cursor_reveal = None;
        self.invalidate_editor_find_matches();
        self.reset_virtual_click_streak();
    }

    /// Restarts the caret blink timer from the current instant.
    pub(super) fn reset_virtual_caret_blink(&mut self) {
        self.virtual_caret_phase_start = Instant::now();
    }

    /// Clears virtual editor click streak tracking.
    pub(super) fn reset_virtual_click_streak(&mut self) {
        self.last_virtual_click_at = None;
        self.last_virtual_click_pos = None;
        self.last_virtual_click_count = 0;
    }

    /// Records a click in the virtual editor and returns the updated streak count.
    ///
    /// # Arguments
    /// - `pointer_pos`: Pointer position in viewport coordinates.
    ///
    /// # Returns
    /// Click streak count in `[1, 3]` for single/double/triple click behavior.
    pub(super) fn register_virtual_click(&mut self, pointer_pos: egui::Pos2) -> u8 {
        let now = Instant::now();
        let count = next_virtual_click_count(
            self.last_virtual_click_at,
            self.last_virtual_click_pos,
            self.last_virtual_click_count,
            pointer_pos,
            now,
        );
        self.last_virtual_click_at = Some(now);
        self.last_virtual_click_pos = Some(pointer_pos);
        self.last_virtual_click_count = count;
        count
    }

    /// Returns the currently selected virtual-editor range as a UTF-8 snapshot.
    ///
    /// # Returns
    /// Selected text when a non-empty selection exists.
    pub(super) fn virtual_selected_text(&self) -> Option<String> {
        let range = self.virtual_editor_state.selection_range()?;
        Some(self.virtual_editor_buffer.slice_chars(range))
    }

    /// Selects the full physical line, including newline when present.
    pub(super) fn virtual_select_line(&mut self, line_idx: usize) {
        let line_count = self.virtual_editor_buffer.line_count();
        if line_idx >= line_count {
            return;
        }
        let start = self.virtual_editor_buffer.line_col_to_char(line_idx, 0);
        let line_len = self.virtual_editor_buffer.line_len_chars(line_idx);
        let end_without_newline = self
            .virtual_editor_buffer
            .line_col_to_char(line_idx, line_len);
        let end = if line_idx + 1 < line_count {
            self.virtual_editor_buffer
                .rope()
                .line_to_char(line_idx + 1)
                .max(end_without_newline)
        } else {
            end_without_newline
        };

        self.virtual_editor_state
            .set_cursor(start, self.virtual_editor_buffer.len_chars());
        self.virtual_editor_state
            .move_cursor(end, self.virtual_editor_buffer.len_chars(), true);
        self.virtual_editor_state.clear_preferred_column();
    }

    fn word_character_at(&self, index: usize) -> bool {
        let rope = self.virtual_editor_buffer.rope();
        let ch = rope.char(index);
        is_editor_word_char(ch)
            || (matches!(ch, '\'' | '’')
                && index > 0
                && index + 1 < rope.len_chars()
                && rope.char(index - 1).is_alphanumeric()
                && rope.char(index + 1).is_alphanumeric())
    }

    /// Finds the previous word boundary for word-left navigation.
    ///
    /// Semantics are intentionally code-editor oriented:
    /// - Skip any non-word characters (whitespace, punctuation/operators, newlines)
    /// - Then land at the *start* of the previous identifier-like run
    ///
    /// This avoids the common "two-step over punctuation" bug where `foo.|bar`
    /// requires an extra keypress to cross `.`.
    ///
    /// # Returns
    /// Cursor index positioned at the previous token start boundary.
    pub(super) fn virtual_word_left(&self, cursor: usize) -> usize {
        let mut idx = self
            .clamp_virtual_cursor_for_render(cursor)
            .min(self.virtual_editor_buffer.len_chars());
        if idx == 0 {
            return 0;
        }

        // Skip separators/whitespace first…
        while idx > 0 && !self.word_character_at(idx - 1) {
            idx -= 1;
        }

        // …then skip the word run itself.
        while idx > 0 && self.word_character_at(idx - 1) {
            idx -= 1;
        }

        idx
    }

    fn advance_virtual_word_right_while<F>(
        &self,
        idx: &mut usize,
        len: usize,
        line_end: &mut usize,
        capped: &mut bool,
        keep_advancing: F,
    ) -> Option<usize>
    where
        F: Fn(usize) -> bool,
    {
        while *idx < len {
            if *capped && *idx >= *line_end {
                return Some(*line_end);
            }
            if !keep_advancing(*idx) {
                break;
            }
            *idx += 1;
            if !*capped && *idx > *line_end {
                (*line_end, *capped) = self.virtual_line_render_boundary(*idx);
            }
        }
        None
    }

    /// Finds the next word boundary for word-right navigation.
    ///
    /// The editor always lands at the *start* of the next word/token run so
    /// word movement, shift-selection, and word-delete-forward all share the
    /// same boundary semantics.
    ///
    /// # Returns
    /// Cursor index positioned at the next token-start boundary.
    pub(super) fn virtual_word_right_start(&self, cursor: usize) -> usize {
        let len = self.virtual_editor_buffer.len_chars();
        let mut idx = self.clamp_virtual_cursor_for_render(cursor).min(len);
        if idx >= len {
            return len;
        }

        let (mut line_end, mut capped) = self.virtual_line_render_boundary(idx);

        if let Some(boundary) = self.advance_virtual_word_right_while(
            &mut idx,
            len,
            &mut line_end,
            &mut capped,
            |index| self.word_character_at(index),
        ) {
            return boundary;
        }
        if let Some(boundary) = self.advance_virtual_word_right_while(
            &mut idx,
            len,
            &mut line_end,
            &mut capped,
            |index| !self.word_character_at(index),
        ) {
            return boundary;
        }

        idx
    }

    /// Move the caret across wrapped rows, preserving the preferred visual column.
    ///
    /// # Arguments
    /// - `up`: True for upward movement, false for downward.
    /// - `select`: Extend the existing selection when true.
    /// - `rows`: Maximum number of wrapped rows to move.
    pub(super) fn move_virtual_vertical(&mut self, up: bool, select: bool, rows: usize) {
        let mut cursor = self.virtual_editor_state.cursor();
        let mut affinity = self.virtual_editor_state.wrap_boundary_affinity();
        let buffer = &self.virtual_editor_buffer;
        let layout = &self.virtual_layout;
        let (mut line, mut row) = self.virtual_cursor_line_row(cursor, affinity);
        let preferred = self
            .virtual_editor_state
            .preferred_column()
            .unwrap_or_else(|| {
                layout
                    .line_row(buffer, line, row)
                    .display_column(buffer, cursor)
            });
        self.virtual_editor_state.set_preferred_column(preferred);

        let len = buffer.len_chars();
        let edge = if up { 0 } else { len };
        for step in 0..rows {
            if step > 0 {
                (line, row) = self.virtual_cursor_line_row(cursor, affinity);
            }
            let (target_line, target_row) = match (up, line, row) {
                (true, _, r) if r > 0 => (line, r - 1),
                (true, l, _) if l > 0 => (l - 1, layout.line_visual_rows(l - 1) - 1),
                (false, _, r) if r + 1 < layout.line_visual_rows(line) => (line, r + 1),
                (false, l, _) if l + 1 < buffer.line_count() => (l + 1, 0),
                _ => {
                    cursor = edge;
                    affinity = WrapBoundaryAffinity::Downstream;
                    break;
                }
            };
            let target = layout.line_row(buffer, target_line, target_row);
            cursor = target.cursor_for_column(buffer, preferred);
            affinity = if cursor == target.chars.end
                && target_row + 1 < layout.line_visual_rows(target_line)
            {
                WrapBoundaryAffinity::Upstream
            } else {
                WrapBoundaryAffinity::Downstream
            };
            if cursor == edge {
                break;
            }
        }
        self.virtual_editor_state.move_cursor(cursor, len, select);
        self.virtual_editor_state
            .set_wrap_boundary_affinity(affinity);
    }

    /// Returns local selection bounds for a rendered line segment, if selected.
    ///
    /// # Arguments
    /// - `line_start`: Global start char index of the rendered line segment.
    /// - `line_chars`: Character length of the rendered line segment.
    ///
    /// # Returns
    /// Local `[start, end)` selection bounds within the line segment.
    pub(super) fn virtual_selection_for_line(
        &self,
        line_start: usize,
        line_chars: usize,
    ) -> Option<Range<usize>> {
        let range = self.virtual_editor_state.selection_range()?;
        let line_end = line_start.saturating_add(line_chars);
        if range.end <= line_start || range.start >= line_end {
            return None;
        }
        let local_start = range.start.saturating_sub(line_start).min(line_chars);
        let local_end = range.end.saturating_sub(line_start).min(line_chars);
        if local_start >= local_end {
            return None;
        }
        Some(local_start..local_end)
    }
}
