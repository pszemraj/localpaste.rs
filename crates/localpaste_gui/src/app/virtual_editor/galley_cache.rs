//! Per-line/per-visual-row galley cache for the virtual editor render path.

use super::buffer::VirtualEditDelta;
use super::visual_rows::splice_vec_by_delta;
use eframe::egui::{Color32, FontId, Galley};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
/// Frame-level render context used to validate galley reuse safety.
pub(crate) struct VirtualGalleyContext {
    wrap_width_bits: u32,
    // Highlight invalidation is driven explicitly from highlight_flow
    // via evict_line_range/evict_all; keep context geometry/style-only.
    use_plain: bool,
    pixels_per_point_bits: u32,
    font_id: FontId,
    text_color: Color32,
}

impl VirtualGalleyContext {
    /// Builds a context key from geometry/style inputs that affect text shaping.
    ///
    /// # Arguments
    /// - `wrap_width`: Effective wrap width in points.
    /// - `use_plain`: Whether syntax highlighting is bypassed.
    /// - `font_id`: Font used for shaping.
    /// - `text_color`: Foreground text color.
    /// - `pixels_per_point`: Current UI scale factor.
    ///
    /// # Returns
    /// A normalized context key safe for cache-compatibility checks.
    pub(crate) fn new(
        wrap_width: f32,
        use_plain: bool,
        font_id: &FontId,
        text_color: Color32,
        pixels_per_point: f32,
    ) -> Self {
        Self {
            wrap_width_bits: wrap_width.max(0.0).round().to_bits(),
            use_plain,
            pixels_per_point_bits: pixels_per_point.to_bits(),
            font_id: font_id.clone(),
            text_color,
        }
    }
}

/// Bound live glyph geometry even when scrolling a single very long line.
const MAX_CACHED_ROWS: usize = 512;

#[derive(Default)]
struct LineGalleyCache {
    rows: Vec<Option<Arc<Galley>>>,
}

#[derive(Default)]
/// Cache of shaped galleys indexed by `(line, visual_row)`.
pub(crate) struct VirtualGalleyCache {
    lines: Vec<LineGalleyCache>,
    context: Option<VirtualGalleyContext>,
    inserted: usize,
}

impl VirtualGalleyCache {
    /// Prepares cache storage for the current frame and invalidates on context changes.
    ///
    /// # Arguments
    /// - `line_count`: Number of physical lines expected this frame.
    /// - `context`: Render-context key used to validate cache reuse.
    pub(crate) fn prepare_frame(&mut self, line_count: usize, context: VirtualGalleyContext) {
        let context_changed = self
            .context
            .as_ref()
            .map(|current| current != &context)
            .unwrap_or(true);
        if context_changed || self.lines.len() != line_count {
            // Any context change (including pixels-per-point) requires fully
            // reshaping visible rows; reusing old galleys would render with stale
            // geometry and produce incorrect caret/selection hit-testing.
            self.lines.clear();
            self.lines.resize_with(line_count, LineGalleyCache::default);
        }
        self.context = Some(context);
    }

    /// Applies a line-level splice after a text delta.
    ///
    /// # Arguments
    /// - `delta`: Line-aligned edit delta describing modified line range.
    /// - `line_count`: Expected post-edit line count.
    pub(crate) fn apply_delta(&mut self, delta: VirtualEditDelta, line_count: usize) {
        if self.lines.is_empty() {
            self.lines.resize_with(line_count, LineGalleyCache::default);
            return;
        }
        if !splice_vec_by_delta(&mut self.lines, delta, line_count, LineGalleyCache::default) {
            self.lines.clear();
            self.lines.resize_with(line_count, LineGalleyCache::default);
        }
    }

    /// Resizes row slots for a line to match the latest wrap layout.
    ///
    /// # Arguments
    /// - `line_idx`: Physical line index.
    /// - `visual_rows`: Wrapped row count for that line.
    pub(crate) fn sync_line_rows(&mut self, line_idx: usize, visual_rows: usize) {
        let Some(line) = self.lines.get_mut(line_idx) else {
            return;
        };
        let visual_rows = visual_rows.max(1);
        if line.rows.len() != visual_rows {
            line.rows.clear();
            line.rows.resize_with(visual_rows, || None);
        }
    }

    /// Returns a cached galley clone for a specific `(line, row)` pair.
    ///
    /// # Arguments
    /// - `line_idx`: Physical line index.
    /// - `row_in_line`: Wrapped-row index within the line.
    ///
    /// # Returns
    /// A cloned cached galley when present.
    pub(crate) fn get(&self, line_idx: usize, row_in_line: usize) -> Option<Arc<Galley>> {
        self.lines
            .get(line_idx)
            .and_then(|line| line.rows.get(row_in_line))
            .and_then(|entry| entry.clone())
    }

    /// Inserts or replaces a cached galley for a specific `(line, row)` pair.
    ///
    /// # Arguments
    /// - `line_idx`: Physical line index.
    /// - `row_in_line`: Wrapped-row index within the line.
    /// - `galley`: Shaped galley to cache.
    pub(crate) fn insert(&mut self, line_idx: usize, row_in_line: usize, galley: Arc<Galley>) {
        // Count insertions conservatively, so edits and partial invalidations
        // never require a full scan to account for removed entries.
        if self.inserted >= MAX_CACHED_ROWS {
            self.evict_all();
        }
        let Some(line) = self.lines.get_mut(line_idx) else {
            return;
        };
        if let Some(slot) = line.rows.get_mut(row_in_line) {
            *slot = Some(galley);
            self.inserted += 1;
        }
    }

    /// Invalidates every cached galley entry while preserving cache shape.
    pub(crate) fn evict_all(&mut self) {
        self.inserted = 0;
        for line in &mut self.lines {
            for row in &mut line.rows {
                *row = None;
            }
        }
    }

    /// Invalidates all cached rows for lines in `range`.
    pub(crate) fn evict_line_range(&mut self, range: Range<usize>) {
        if range.is_empty() {
            return;
        }
        let start = range.start.min(self.lines.len());
        let end = range.end.min(self.lines.len());
        for idx in start..end {
            if let Some(line) = self.lines.get_mut(idx) {
                for row in &mut line.rows {
                    *row = None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::tests::shaped_test_galley;

    #[test]
    fn apply_delta_splices_line_cache_without_touching_suffix_prefix() {
        let mut cache = VirtualGalleyCache {
            lines: vec![
                LineGalleyCache::default(),
                LineGalleyCache::default(),
                LineGalleyCache::default(),
                LineGalleyCache::default(),
            ],
            context: None,
            inserted: 0,
        };
        let delta = VirtualEditDelta {
            start_line: 1,
            old_end_line: 2,
            new_end_line: 3,
            char_delta: 0,
        };
        cache.apply_delta(delta, 5);
        assert_eq!(cache.lines.len(), 5);
    }

    #[test]
    fn sync_line_rows_resets_row_cache_when_row_count_changes() {
        let mut cache = VirtualGalleyCache::default();
        cache.prepare_frame(
            2,
            VirtualGalleyContext::new(300.0, false, &FontId::monospace(14.0), Color32::WHITE, 1.0),
        );
        cache.sync_line_rows(0, 2);
        assert_eq!(cache.lines[0].rows.len(), 2);
        cache.sync_line_rows(0, 1);
        assert_eq!(cache.lines[0].rows.len(), 1);
        cache.sync_line_rows(0, MAX_CACHED_ROWS + 1);
        let galley = shaped_test_galley();
        for row in 0..=MAX_CACHED_ROWS {
            cache.insert(0, row, galley.clone());
        }
        assert!(cache.get(0, 0).is_none());
        assert!(cache.get(0, MAX_CACHED_ROWS).is_some());
        assert!(Arc::strong_count(&galley) <= 3);
    }

    #[test]
    fn evict_line_range_only_clears_targeted_lines() {
        let mut cache = VirtualGalleyCache::default();
        cache.prepare_frame(
            3,
            VirtualGalleyContext::new(300.0, false, &FontId::monospace(14.0), Color32::WHITE, 1.0),
        );
        for idx in 0..3 {
            cache.sync_line_rows(idx, 1);
            cache.insert(idx, 0, shaped_test_galley());
        }

        cache.evict_line_range(1..2);
        assert!(cache.get(0, 0).is_some());
        assert!(cache.get(1, 0).is_none());
        assert!(cache.get(2, 0).is_some());
    }

    #[test]
    fn prepare_frame_invalidates_cached_rows_when_pixels_per_point_changes() {
        let mut cache = VirtualGalleyCache::default();
        cache.prepare_frame(
            1,
            VirtualGalleyContext::new(300.0, false, &FontId::monospace(14.0), Color32::WHITE, 1.0),
        );
        cache.sync_line_rows(0, 1);
        cache.insert(0, 0, shaped_test_galley());
        assert!(cache.get(0, 0).is_some());

        cache.prepare_frame(
            1,
            VirtualGalleyContext::new(300.0, false, &FontId::monospace(14.0), Color32::WHITE, 1.25),
        );
        cache.sync_line_rows(0, 1);
        assert!(cache.get(0, 0).is_none());
    }
}
