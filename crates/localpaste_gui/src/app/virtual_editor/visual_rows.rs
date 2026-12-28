//! Visual-row (wrapped row) layout cache for true virtualization.
//!
//! Scroll domain is visual rows, not physical lines.

use super::buffer::{RopeBuffer, VirtualEditDelta};
use super::state::WrapBoundaryAffinity;
use std::ops::Range;
use unicode_width::UnicodeWidthChar;

/// Display columns `ch` occupies in the editor's monospace galleys.
///
/// epaint draws `\t` as a fixed advance of `TAB_SIZE` spaces with no tab stops,
/// so the width never depends on position. Other control characters count as one column.
fn char_display_columns(ch: char) -> usize {
    if ch == '\t' {
        eframe::egui::FontTweak::default().tab_size as usize
    } else {
        UnicodeWidthChar::width(ch).unwrap_or(1)
    }
}

#[derive(Clone, Debug)]
struct LineWrapMetrics {
    chars: usize,
    unit_width: bool,
    // The first row starts at zero. Each subsequent start is a word or hard break.
    wraps: Box<[usize]>,
}

/// A resolved visual row in the Rope buffer.
pub(crate) struct WrappedRow {
    /// Global character offset of the containing line.
    pub(crate) line_start: usize,
    /// Global character range of this row, excluding any line ending.
    pub(crate) chars: Range<usize>,
    unit_width: bool,
}

impl WrappedRow {
    fn columns_to<'a>(
        &self,
        buffer: &'a RopeBuffer,
        end: usize,
    ) -> impl Iterator<Item = usize> + 'a {
        buffer
            .rope()
            .slice(self.chars.start..end)
            .chars()
            .scan(0usize, |columns, ch| {
                *columns += char_display_columns(ch);
                Some(*columns)
            })
    }

    /// Returns a cursor's visual column relative to the start of this row.
    ///
    /// # Arguments
    /// - `buffer`: Buffer for which this row was resolved.
    /// - `cursor`: Global character offset.
    ///
    /// # Returns
    /// The display width from the row start to the clamped character offset.
    pub(crate) fn display_column(&self, buffer: &RopeBuffer, cursor: usize) -> usize {
        let end = cursor.clamp(self.chars.start, self.chars.end);
        if self.unit_width {
            end - self.chars.start
        } else {
            self.columns_to(buffer, end).last().unwrap_or(0)
        }
    }

    /// Returns an absolute character offset at or before a row-local column.
    ///
    /// # Arguments
    /// - `buffer`: Buffer for which this row was resolved.
    /// - `column`: Desired display column relative to the row start.
    ///
    /// # Returns
    /// A cursor position within this row, rounding down inside wide glyphs and tabs.
    pub(crate) fn cursor_for_column(&self, buffer: &RopeBuffer, column: usize) -> usize {
        if self.unit_width {
            return self.chars.start.saturating_add(column).min(self.chars.end);
        }
        if column == 0 && self.chars.start == self.line_start {
            // Column zero on a physical line precedes even its leading zero-width characters.
            return self.chars.start;
        }
        let Some((last, width)) = self
            .columns_to(buffer, self.chars.end)
            .take_while(|&width| width <= column)
            .enumerate()
            .last()
        else {
            return self.chars.start;
        };
        if width == 0 && self.chars.start == self.line_start && last + 1 == self.chars.len() {
            self.chars.start
        } else {
            self.chars.start + last + 1
        }
    }
}

#[derive(Clone, Debug, Default)]
struct RowFenwick {
    tree: Vec<usize>,
}

impl RowFenwick {
    fn len(&self) -> usize {
        self.tree.len().saturating_sub(1)
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.tree.clear();
    }

    fn rebuild_from_metrics(&mut self, metrics: &[LineWrapMetrics]) {
        let len = metrics.len();
        self.tree.clear();
        self.tree.resize(len.saturating_add(1), 0);
        for (idx, entry) in metrics.iter().enumerate() {
            self.tree[idx.saturating_add(1)] = entry.wraps.len() + 1;
        }
        for idx in 1..=len {
            let parent = idx.saturating_add(idx & idx.wrapping_neg());
            if parent <= len {
                self.tree[parent] = self.tree[parent].saturating_add(self.tree[idx]);
            }
        }
    }

    fn total_rows(&self) -> usize {
        self.prefix_sum_exclusive(self.len())
    }

    fn prefix_sum_exclusive(&self, end: usize) -> usize {
        let mut idx = end.min(self.len());
        let mut sum = 0usize;
        while idx > 0 {
            sum = sum.saturating_add(self.tree[idx]);
            idx = idx.saturating_sub(idx & idx.wrapping_neg());
        }
        sum
    }

    fn add_signed(&mut self, line: usize, diff: isize) -> bool {
        if diff == 0 {
            return true;
        }
        let len = self.len();
        if line >= len {
            return false;
        }
        let delta = diff.unsigned_abs();
        let mut idx = line.saturating_add(1);
        while idx <= len {
            if diff > 0 {
                self.tree[idx] = self.tree[idx].saturating_add(delta);
            } else {
                let Some(next) = self.tree[idx].checked_sub(delta) else {
                    return false;
                };
                self.tree[idx] = next;
            }
            idx = idx.saturating_add(idx & idx.wrapping_neg());
        }
        true
    }

    fn line_for_row(&self, row: usize) -> Option<usize> {
        let len = self.len();
        if len == 0 {
            return None;
        }
        let mut bit = 1usize;
        while bit < len {
            bit <<= 1;
        }

        let mut idx = 0usize;
        let mut consumed = 0usize;
        let mut step = bit;
        while step > 0 {
            let next = idx.saturating_add(step);
            if next <= len {
                let candidate = consumed.saturating_add(self.tree[next]);
                if candidate <= row {
                    idx = next;
                    consumed = candidate;
                }
            }
            step >>= 1;
        }
        Some(idx.min(len.saturating_sub(1)))
    }
}

/// Visual-row layout cache with Fenwick-backed row index mapping.
#[derive(Clone, Debug, Default)]
pub(crate) struct VisualRowLayoutCache {
    revision: u64,
    wrap_width: u32,
    line_height_bits: u32,
    char_width_bits: u32,
    wrap_cols: usize,
    line_metrics: Vec<LineWrapMetrics>,
    row_index: RowFenwick,
    #[cfg(test)]
    row_index_rebuilds: u64,
    #[cfg(test)]
    row_index_incremental_updates: u64,
}

impl VisualRowLayoutCache {
    fn rebuild_row_index_from_metrics(&mut self) {
        self.row_index.rebuild_from_metrics(&self.line_metrics);
        #[cfg(test)]
        {
            self.row_index_rebuilds = self.row_index_rebuilds.saturating_add(1);
        }
    }

    fn apply_row_index_delta(&mut self, line: usize, diff: isize) -> bool {
        if diff == 0 {
            return true;
        }
        if !self.row_index.add_signed(line, diff) {
            return false;
        }
        #[cfg(test)]
        {
            self.row_index_incremental_updates =
                self.row_index_incremental_updates.saturating_add(1);
        }
        true
    }

    /// Returns true when geometry/text keys no longer match.
    ///
    /// # Arguments
    /// - `revision`: Expected rope revision.
    /// - `wrap_width`: Current wrap width in points.
    /// - `line_height`: Current line height in points.
    /// - `char_width`: Current monospace character width in points.
    /// - `line_count`: Current physical line count in the buffer.
    ///
    /// # Returns
    /// `true` when cached metrics are stale and should be rebuilt.
    pub(crate) fn needs_rebuild(
        &self,
        revision: u64,
        wrap_width: f32,
        line_height: f32,
        char_width: f32,
        line_count: usize,
    ) -> bool {
        self.revision != revision
            || self.wrap_width != wrap_width.max(0.0).round() as u32
            || self.line_height_bits != line_height.to_bits()
            || self.char_width_bits != char_width.to_bits()
            || self.line_metrics.len() != line_count
            || self.row_index.len() != line_count
    }

    /// Rebuild all line metrics + row index.
    ///
    /// # Arguments
    /// - `buffer`: Source text buffer.
    /// - `wrap_width`: Viewport wrap width in points.
    /// - `line_height`: Effective row height in points.
    /// - `char_width`: Monospace character width in points.
    ///
    /// # Panics
    /// Panics only if internal line iteration and metric vectors become inconsistent.
    pub(crate) fn rebuild(
        &mut self,
        buffer: &RopeBuffer,
        wrap_width: f32,
        line_height: f32,
        char_width: f32,
    ) {
        let wrap_width_u32 = wrap_width.max(0.0).round() as u32;
        self.revision = buffer.revision();
        self.wrap_width = wrap_width_u32;
        self.line_height_bits = line_height.to_bits();
        self.char_width_bits = char_width.to_bits();

        let cols = ((wrap_width_u32 as f32 / char_width.max(1.0)).floor() as usize).max(1);
        self.wrap_cols = cols;

        self.line_metrics.clear();
        self.line_metrics
            .extend((0..buffer.line_count()).map(|line| measure_line(buffer, line, cols)));
        self.rebuild_row_index_from_metrics();
    }

    /// Patch-update metrics by edit delta.
    ///
    /// Returns false when caller should do a full rebuild.
    ///
    /// # Arguments
    /// - `buffer`: Buffer after applying the text mutation.
    /// - `delta`: Line-aligned edit delta describing the mutation window.
    ///
    /// # Returns
    /// `true` when incremental patching succeeded, `false` when caller should rebuild.
    ///
    /// # Panics
    /// Panics only if `delta` validation and generated replacement metrics diverge.
    pub(crate) fn apply_delta(&mut self, buffer: &RopeBuffer, delta: VirtualEditDelta) -> bool {
        if self.line_metrics.is_empty() || self.row_index.len() != self.line_metrics.len() {
            return false;
        }
        if self.char_width_bits == 0 || self.line_height_bits == 0 {
            return false;
        }

        let old_len = self.line_metrics.len();
        let new_len = buffer.line_count();
        let old_start = delta.start_line;
        let old_end_excl = delta.old_end_line.saturating_add(1);

        if old_start >= old_len || old_end_excl > old_len || old_start >= old_end_excl {
            return false;
        }
        if delta.new_end_line >= new_len || delta.new_end_line < old_start {
            return false;
        }

        let old_count = old_end_excl - old_start;
        let new_count = delta.new_end_line - old_start + 1;
        let expected_len = old_len.saturating_sub(old_count).saturating_add(new_count);
        if expected_len != new_len {
            return false;
        }

        let char_width = f32::from_bits(self.char_width_bits).max(1.0);
        let computed_cols = ((self.wrap_width as f32 / char_width).floor() as usize).max(1);
        if computed_cols != self.wrap_cols.max(1) {
            return false;
        }

        let cols = self.wrap_cols.max(1);
        let replacement =
            (old_start..=delta.new_end_line).map(|line| measure_line(buffer, line, cols));
        if old_count != new_count {
            self.line_metrics
                .splice(old_start..old_end_excl, replacement);
            self.rebuild_row_index_from_metrics();
        } else {
            for (line, metrics) in (old_start..old_end_excl).zip(replacement) {
                let old_wraps = self.line_metrics[line].wraps.len();
                let new_wraps = metrics.wraps.len();
                let Ok(magnitude) = isize::try_from(new_wraps.abs_diff(old_wraps)) else {
                    return false;
                };
                let diff = if new_wraps < old_wraps {
                    -magnitude
                } else {
                    magnitude
                };
                self.line_metrics[line] = metrics;
                if !self.apply_row_index_delta(line, diff) {
                    return false;
                }
            }
        }

        self.revision = buffer.revision();
        true
    }

    /// Rebuild from cached geometry if prior measurements are available.
    ///
    /// # Returns
    /// `true` when cached geometry was valid enough to rebuild, otherwise `false`.
    pub(crate) fn rebuild_with_cached_geometry(&mut self, buffer: &RopeBuffer) -> bool {
        if self.char_width_bits == 0 || self.line_height_bits == 0 {
            return false;
        }
        let wrap_width = self.wrap_width as f32;
        let line_height = f32::from_bits(self.line_height_bits);
        let char_width = f32::from_bits(self.char_width_bits);
        if !line_height.is_finite()
            || line_height <= 0.0
            || !char_width.is_finite()
            || char_width <= 0.0
        {
            return false;
        }
        self.rebuild(buffer, wrap_width, line_height, char_width);
        true
    }

    /// Number of monospace wrap columns.
    ///
    /// # Returns
    /// Effective wrap columns, clamped to at least `1`.
    #[cfg(test)]
    pub(crate) fn wrap_columns(&self) -> usize {
        self.wrap_cols.max(1)
    }

    /// Total visual row count.
    ///
    /// # Returns
    /// Sum of wrapped rows across all physical lines.
    pub(crate) fn total_rows(&self) -> usize {
        self.row_index.total_rows()
    }

    /// Cached character length for a line.
    ///
    /// # Returns
    /// Cached visible char count for `line`, or `0` when out of bounds.
    pub(crate) fn line_chars(&self, line: usize) -> usize {
        self.line_metrics.get(line).map(|m| m.chars).unwrap_or(0)
    }

    /// Cached visual-row count for a line.
    ///
    /// # Returns
    /// Number of wrapped rows occupied by `line`, clamped to at least `1`.
    pub(crate) fn line_visual_rows(&self, line: usize) -> usize {
        self.line_metrics
            .get(line)
            .map(|m| m.wraps.len() + 1)
            .unwrap_or(1)
    }

    /// Start visual row for a physical line.
    ///
    /// # Returns
    /// Global visual-row index where `line` begins.
    pub(crate) fn line_start_row(&self, line: usize) -> usize {
        if line > self.line_metrics.len() {
            return self.total_rows();
        }
        self.row_index.prefix_sum_exclusive(line)
    }

    /// Map visual row to (physical line, row in that line).
    ///
    /// # Returns
    /// A tuple of `(line_index, row_within_line)`.
    pub(crate) fn row_to_line(&self, row: usize) -> (usize, usize) {
        if self.line_metrics.is_empty() || self.row_index.len() != self.line_metrics.len() {
            return (0, 0);
        }
        let total = self.total_rows().max(1);
        let row = row.min(total.saturating_sub(1));
        let line = self
            .row_index
            .line_for_row(row)
            .unwrap_or(0)
            .min(self.line_metrics.len().saturating_sub(1));
        let max_row = self.line_visual_rows(line).saturating_sub(1);
        let line_start = self.row_index.prefix_sum_exclusive(line);
        let row_in_line = row.saturating_sub(line_start).min(max_row);
        (line, row_in_line)
    }

    /// Locate a character offset in the line's wrapped rows.
    ///
    /// # Arguments
    /// - `line`: Physical line index.
    /// - `column`: Character offset in the line.
    /// - `affinity`: Which row owns a character offset at an exact break.
    ///
    /// # Returns
    /// The zero-based row within the line, using affinity at an exact break.
    pub(crate) fn line_row_for_char(
        &self,
        line: usize,
        column: usize,
        affinity: WrapBoundaryAffinity,
    ) -> usize {
        self.line_metrics.get(line).map_or(0, |metrics| {
            metrics.wraps.partition_point(|&start| {
                start < column || (start == column && affinity == WrapBoundaryAffinity::Downstream)
            })
        })
    }

    /// Resolve a visual row in a known physical line.
    ///
    /// # Arguments
    /// - `buffer`: Source text buffer.
    /// - `line`: Physical line index.
    /// - `row`: Visual row within the line.
    ///
    /// # Returns
    /// The requested row, clamped to the line's last row, or the whole line before layout.
    /// An out-of-range line resolves to an empty row at EOF.
    ///
    /// # Panics
    /// Panics only if the cached line metrics are internally inconsistent.
    pub(crate) fn line_row(&self, buffer: &RopeBuffer, line: usize, row: usize) -> WrappedRow {
        let line_start = buffer.rope().line_to_char(line.min(buffer.line_count()));
        let line_chars = buffer.line_len_chars(line);
        let Some(metrics) = self.line_metrics.get(line) else {
            return WrappedRow {
                line_start,
                chars: line_start..line_start + line_chars,
                unit_width: false,
            };
        };
        let row = row.min(metrics.wraps.len());
        let start = if row == 0 {
            0
        } else {
            metrics.wraps[row - 1].min(line_chars)
        };
        let end = metrics
            .wraps
            .get(row)
            .copied()
            .unwrap_or(metrics.chars)
            .min(line_chars);
        WrappedRow {
            line_start,
            chars: line_start + start..line_start + end,
            unit_width: metrics.unit_width,
        }
    }
}

/// Generic splice helper for line-aligned vectors patched by VirtualEditDelta.
///
/// # Arguments
/// - `vec`: Existing line-aligned vector to patch in place.
/// - `delta`: Line-aligned mutation window from the text edit.
/// - `new_len`: Expected vector length after patching.
/// - `make_new`: Factory called once for each inserted replacement slot.
///
/// # Returns
/// `true` when splice validation succeeded and vector length matches `new_len`.
pub(crate) fn splice_vec_by_delta<T, F>(
    vec: &mut Vec<T>,
    delta: VirtualEditDelta,
    new_len: usize,
    mut make_new: F,
) -> bool
where
    F: FnMut() -> T,
{
    let old_len = vec.len();
    if old_len == 0 {
        return false;
    }
    let old_start = delta.start_line;
    let old_end_excl = delta.old_end_line.saturating_add(1);
    if old_start >= old_len || old_end_excl > old_len || old_start >= old_end_excl {
        return false;
    }

    let old_count = old_end_excl - old_start;
    let new_count = delta
        .new_end_line
        .saturating_sub(delta.start_line)
        .saturating_add(1);
    let expected_len = old_len.saturating_sub(old_count).saturating_add(new_count);
    if expected_len != new_len {
        return false;
    }

    vec.splice(old_start..old_end_excl, (0..new_count).map(|_| make_new()));
    vec.len() == new_len
}

fn measure_line(buffer: &RopeBuffer, line: usize, cols: usize) -> LineWrapMetrics {
    let chars = buffer.line_len_chars(line);
    let line_slice = buffer.rope().line(line).slice(..chars);
    let mut unit_width = true;
    let mut wraps = Vec::new();
    let mut row_columns = 0usize;
    let mut last_break = None;
    for (idx, ch) in line_slice.chars().enumerate() {
        let width = char_display_columns(ch);
        unit_width &= width == 1;
        if width > 0 && row_columns > 0 && row_columns + width > cols {
            if let Some((break_idx, break_cols)) = last_break.take() {
                wraps.push(break_idx);
                row_columns -= break_cols;
                if row_columns > 0 && row_columns + width > cols {
                    wraps.push(idx);
                    row_columns = 0;
                }
            } else {
                wraps.push(idx);
                row_columns = 0;
            }
        }
        row_columns += width;
        if ch.is_whitespace()
            || matches!(
                ch,
                '-' | '_' | '/' | '\\' | '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}'
            )
        {
            last_break = Some((idx + 1, row_columns));
        }
    }
    LineWrapMetrics {
        chars,
        unit_width,
        wraps: wraps.into_boxed_slice(),
    }
}

#[cfg(test)]
#[path = "visual_rows_tests.rs"]
mod tests;
