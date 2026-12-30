//! Syntax highlighting caches and worker support for the native GUI editor.

mod markdown;
mod reuse;
mod syntax;
#[cfg(test)]
mod tests;
mod worker;

use eframe::egui::{
    self,
    text::{LayoutJob, LayoutSection, TextFormat},
    Color32, FontId, Stroke,
};
use egui_extras::syntax_highlighting::CodeTheme;
use ropey::Rope;
use std::ops::Range;
use syntect::highlighting::{HighlightState, ThemeSet};
use syntect::parsing::ParseState;
use syntect::parsing::SyntaxSet;

pub(super) use reuse::{
    align_old_lines_by_hash, hash_bytes, line_hash_matches, line_start_state_matches,
};
pub(super) use syntax::{resolve_syntax, syntect_language_hint};
pub(super) use worker::{spawn_highlight_worker, HighlightWorker};

#[derive(Clone, PartialEq, Eq)]
struct HighlightStateSnapshot {
    parse: ParseState,
    highlight: HighlightState,
}

/// Builds a layout job for a wrapped visual-row segment from a physical line.
///
/// `line_byte_range` is relative to the original physical line bytes and is used
/// to intersect highlight spans onto this segment.
///
/// # Arguments
/// - `ui`: UI context used for default text styling.
/// - `segment`: Owned text segment for the target visual row.
/// - `editor_font`: Font id used by editor rendering.
/// - `render_line`: Optional highlight spans for the full physical line.
/// - `use_plain`: When `true`, bypass highlight spans.
/// - `line_byte_range`: Segment byte range within the physical line.
///
/// # Returns
/// Layout job representing one unwrapped visual-row segment.
///
/// # Panics
/// Panics if supplied highlight ranges violate expected segment invariants.
pub(super) fn build_virtual_line_segment_job_owned(
    ui: &egui::Ui,
    segment: String,
    editor_font: &FontId,
    render_line: Option<&HighlightRenderLine>,
    use_plain: bool,
    line_byte_range: Range<usize>,
) -> LayoutJob {
    let Some(render_line) = render_line.filter(|_| !use_plain) else {
        return LayoutJob::simple(
            segment,
            editor_font.clone(),
            ui.visuals().text_color(),
            f32::INFINITY,
        );
    };
    let mut job = LayoutJob {
        text: segment,
        ..Default::default()
    };
    job.wrap.max_width = f32::INFINITY;

    let line_len = job.text.len();
    let default_format = TextFormat {
        font_id: editor_font.clone(),
        color: ui.visuals().text_color(),
        ..Default::default()
    };
    let mut push_section = |range: Range<usize>, format| {
        if !range.is_empty() {
            job.sections.push(LayoutSection {
                leading_space: 0.0,
                byte_range: range.start.into()..range.end.into(),
                format,
            });
        }
    };
    let mut cursor = 0;
    let spans = &render_line.spans;
    let first = spans.partition_point(|span| span.range.end <= line_byte_range.start);
    for span in &spans[first..] {
        if span.range.start >= line_byte_range.end {
            break;
        }
        let start = span.range.start.saturating_sub(line_byte_range.start);
        let end = span
            .range
            .end
            .min(line_byte_range.end)
            .saturating_sub(line_byte_range.start);
        let start = job.text.floor_char_boundary(start).max(cursor);
        let end = job.text.ceil_char_boundary(end);
        if start >= end {
            continue;
        }
        push_section(cursor..start, default_format.clone());
        push_section(start..end, render_span_to_format(span, editor_font));
        cursor = end;
    }
    push_section(cursor..line_len, default_format);
    #[cfg(debug_assertions)]
    assert_sections_use_char_boundaries(&job);
    job
}

/// Provides reusable syntect sets for worker and UI layouts.
pub(super) struct SyntectSettings {
    pub(super) ps: SyntaxSet,
    pub(super) ts: ThemeSet,
}

impl Default for SyntectSettings {
    fn default() -> Self {
        markdown::settings()
    }
}

/// Maps an egui code theme to a syntect theme key.
///
/// # Returns
/// Syntect theme identifier matching the current light/dark mode.
pub(super) fn syntect_theme_key(theme: &CodeTheme) -> &'static str {
    if theme.is_dark() {
        "base16-mocha.dark"
    } else {
        "Solarized (light)"
    }
}

fn render_span_to_format(span: &HighlightSpan, editor_font: &FontId) -> TextFormat {
    let color = Color32::from_rgba_unmultiplied(
        span.style.color[0],
        span.style.color[1],
        span.style.color[2],
        span.style.color[3],
    );
    TextFormat {
        font_id: editor_font.clone(),
        color,
        italics: span.style.italics,
        underline: if span.style.underline {
            Stroke::new(1.0, color)
        } else {
            Stroke::NONE
        },
        ..Default::default()
    }
}

#[cfg(any(debug_assertions, test))]
fn assert_sections_use_char_boundaries(job: &LayoutJob) {
    for section in &job.sections {
        assert!(
            job.text.is_char_boundary(section.byte_range.start.0),
            "layout section start is not a char boundary"
        );
        assert!(
            job.text.is_char_boundary(section.byte_range.end.0),
            "layout section end is not a char boundary"
        );
    }
}

#[derive(Clone, PartialEq, Eq)]
struct HighlightSpan {
    range: Range<usize>,
    style: HighlightStyle,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct HighlightStyle {
    color: [u8; 4],
    italics: bool,
    underline: bool,
}

/// Highlight spans for a single rendered line.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct HighlightRenderLine {
    len: usize,
    /// Nonoverlapping spans in byte order within the physical line.
    spans: Vec<HighlightSpan>,
}

impl HighlightRenderLine {
    #[cfg(test)]
    /// Creates a plain (unhighlighted) render line for tests.
    ///
    /// # Returns
    /// Render line with no highlight spans and provided byte length.
    pub(super) fn plain(len: usize) -> Self {
        Self {
            len,
            spans: Vec::new(),
        }
    }

    #[cfg(test)]
    /// Returns the stored byte length for this render line.
    ///
    /// # Returns
    /// Line byte length used by highlighting/layout tests.
    pub(super) fn len_for_test(&self) -> usize {
        self.len
    }
}

/// Highlight rendering output for an entire buffer snapshot.
#[derive(Clone)]
pub(super) struct HighlightRender {
    pub(super) paste_id: String,
    pub(super) revision: u64,
    pub(super) text_len: usize,
    /// Worker base snapshot used to compute `changed_line_range`.
    pub(super) base_revision: Option<u64>,
    pub(super) base_text_len: Option<usize>,
    pub(super) language_hint: String,
    pub(super) theme_key: String,
    /// Best-effort changed line range versus the previous worker snapshot.
    /// `None` means unknown and callers should fall back to structural diffing.
    pub(super) changed_line_range: Option<Range<usize>>,
    pub(super) lines: Vec<HighlightRenderLine>,
}

impl HighlightRender {
    /// Unchanged cached rows move with the rope. New rows may only use a matching snapshot.
    ///
    /// # Returns
    /// Spans for this physical line when both the revision and body length still match.
    ///
    /// # Arguments
    /// - `buffer`: Editor snapshot. The worker measures text and spans in UTF-8 bytes.
    /// - `line`: Zero-based physical line to shape.
    pub(super) fn current_line(
        &self,
        buffer: &super::RopeBuffer,
        line: usize,
    ) -> Option<&HighlightRenderLine> {
        if self.revision == buffer.revision() && self.text_len == buffer.len_bytes() {
            self.lines.get(line)
        } else {
            None
        }
    }
}

/// Highlight patch output for a changed line range within a buffer snapshot.
#[derive(Clone)]
pub(super) struct HighlightPatch {
    pub(super) paste_id: String,
    pub(super) revision: u64,
    pub(super) text_len: usize,
    pub(super) base_revision: u64,
    pub(super) base_text_len: usize,
    pub(super) language_hint: String,
    pub(super) theme_key: String,
    pub(super) total_lines: usize,
    pub(super) line_range: Range<usize>,
    pub(super) lines: Vec<HighlightRenderLine>,
}

/// Worker output event carrying either full-highlight render or range patch.
#[derive(Clone)]
pub(super) enum HighlightWorkerResult {
    Render(HighlightRender),
    Patch(HighlightPatch),
}

/// Worker output owned by one lifetime of the active editor buffer.
pub(super) struct HighlightWorkerReply {
    pub(super) buffer_epoch: u64,
    pub(super) result: HighlightWorkerResult,
}

impl HighlightRender {
    /// Checks whether render context matches paste/language/theme identifiers.
    ///
    /// # Arguments
    /// - `paste_id`: Target paste id.
    /// - `language_hint`: Canonical language hint.
    /// - `theme_key`: Syntect theme key.
    ///
    /// # Returns
    /// `true` when context identifiers match.
    pub(super) fn matches_context(
        &self,
        paste_id: &str,
        language_hint: &str,
        theme_key: &str,
    ) -> bool {
        self.paste_id == paste_id
            && self.language_hint == language_hint
            && self.theme_key == theme_key
    }

    /// Checks whether render snapshot exactly matches revision + context.
    ///
    /// # Arguments
    /// - `revision`: Expected revision.
    /// - `text_len`: Expected text byte length.
    /// - `language_hint`: Canonical language hint.
    /// - `theme_key`: Syntect theme key.
    /// - `paste_id`: Target paste id.
    ///
    /// # Returns
    /// `true` when revision, length, and context all match.
    pub(super) fn matches_exact(
        &self,
        revision: u64,
        text_len: usize,
        language_hint: &str,
        theme_key: &str,
        paste_id: &str,
    ) -> bool {
        self.revision == revision
            && self.text_len == text_len
            && self.matches_context(paste_id, language_hint, theme_key)
    }
}

/// Highlight request payload sent to the worker thread.
#[derive(Clone)]
pub(super) struct HighlightRequest {
    pub(super) buffer_epoch: u64,
    pub(super) paste_id: String,
    pub(super) revision: u64,
    pub(super) text: HighlightRequestText,
    pub(super) language_hint: String,
    pub(super) theme_key: String,
    pub(super) edit_hint: Option<VirtualEditHint>,
    pub(super) patch_base_revision: Option<u64>,
    pub(super) patch_base_text_len: Option<usize>,
}

/// Snapshot payload transported to the highlight worker.
#[derive(Clone)]
pub(super) enum HighlightRequestText {
    Rope(Rope),
}

impl HighlightRequestText {
    /// Returns request text length in bytes.
    ///
    /// # Returns
    /// UTF-8 byte length of owned string or rope payload.
    pub(super) fn len_bytes(&self) -> usize {
        match self {
            Self::Rope(rope) => rope.len_bytes(),
        }
    }
}

/// Lightweight edit metadata captured from virtual-editor operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct VirtualEditHint {
    /// Byte offset before the edit, mapped onto the editor's Rope line coordinates.
    pub(super) start_byte: usize,
    pub(super) touched_lines: usize,
    pub(super) inserted_chars: usize,
    pub(super) deleted_chars: usize,
}

/// Metadata used to coalesce highlight requests while typing.
pub(super) struct HighlightRequestMeta {
    pub(super) paste_id: String,
    pub(super) revision: u64,
    pub(super) text_len: usize,
    pub(super) language_hint: String,
    pub(super) theme_key: String,
}

impl HighlightRequestMeta {
    /// Checks whether metadata matches a target revision/context tuple.
    ///
    /// # Arguments
    /// - `revision`: Expected revision.
    /// - `text_len`: Expected text byte length.
    /// - `language_hint`: Expected language hint.
    /// - `theme_key`: Expected theme key.
    /// - `paste_id`: Expected paste id.
    ///
    /// # Returns
    /// `true` when all metadata fields match.
    pub(super) fn matches(
        &self,
        revision: u64,
        text_len: usize,
        language_hint: &str,
        theme_key: &str,
        paste_id: &str,
    ) -> bool {
        self.revision == revision
            && self.text_len == text_len
            && self.language_hint == language_hint
            && self.theme_key == theme_key
            && self.paste_id == paste_id
    }

    /// Returns `true` when request metadata identifies the same render output.
    ///
    /// # Returns
    /// `true` when `self` and `render` metadata identify the same render snapshot.
    pub(super) fn matches_render(&self, render: &HighlightRender) -> bool {
        self.revision == render.revision
            && self.text_len == render.text_len
            && self.language_hint == render.language_hint
            && self.theme_key == render.theme_key
            && self.paste_id == render.paste_id
    }
}
