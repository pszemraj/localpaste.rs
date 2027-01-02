//! Rope-backed text storage for the virtual editor.

use ropey::Rope;
use std::fmt;
use std::ops::Range;

use crate::app::text_coords::line_for_char;

/// Delta summary for a virtual editor text mutation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct VirtualEditDelta {
    /// Line where the mutation started in the pre-edit buffer.
    pub(crate) start_line: usize,
    /// Last impacted line index in the pre-edit buffer.
    pub(crate) old_end_line: usize,
    /// Last impacted line index in the post-edit buffer.
    pub(crate) new_end_line: usize,
    /// Character delta (`new_chars - old_chars`) from the mutation.
    pub(crate) char_delta: isize,
}

/// Rope-backed content buffer used by the virtualized editor path.
#[derive(Clone, Default)]
pub(crate) struct RopeBuffer {
    rope: Rope,
    revision: u64,
    char_len: usize,
}

impl RopeBuffer {
    /// Create a new buffer from UTF-8 text.
    ///
    /// # Returns
    /// A buffer initialized with `text` and revision `0`.
    pub(crate) fn new(text: &str) -> Self {
        let rope = Rope::from_str(text);
        let char_len = rope.len_chars();
        Self {
            rope,
            revision: 0,
            char_len,
        }
    }

    /// Find the next or previous extended grapheme boundary without flattening
    /// the rope. Graphemes can span chunks, including pairs of regional indicators.
    ///
    /// # Arguments
    /// - `index`: Character offset, clamped to the buffer.
    /// - `forward`: Advance when true and retreat otherwise.
    ///
    /// # Returns
    /// The adjacent grapheme boundary or the nearest document edge.
    ///
    /// # Panics
    /// Only if the rope chunk covering the cursor is inconsistent with its byte index.
    pub(crate) fn grapheme_boundary(&self, index: usize, forward: bool) -> usize {
        use unicode_segmentation::{GraphemeCursor, GraphemeIncomplete};
        let rope = &self.rope;
        let byte = rope.char_to_byte(index.min(self.len_chars()));
        let mut cursor = GraphemeCursor::new(byte, rope.len_bytes(), true);
        let mut pos = byte;
        loop {
            let (chunk, start, _, _) = rope.chunk_at_byte(pos);
            let boundary = if forward {
                cursor.next_boundary(chunk, start)
            } else {
                cursor.prev_boundary(chunk, start)
            };
            match boundary {
                Ok(Some(end)) => return rope.byte_to_char(end),
                Ok(None) => return if forward { self.len_chars() } else { 0 },
                Err(GraphemeIncomplete::PrevChunk) => pos = start.saturating_sub(1),
                Err(GraphemeIncomplete::NextChunk) => pos = start + chunk.len(),
                Err(GraphemeIncomplete::PreContext(end)) => {
                    let (prior, offset, _, _) = rope.chunk_at_byte(end - 1);
                    cursor.provide_context(&prior[..end - offset], offset);
                }
                Err(GraphemeIncomplete::InvalidOffset) => {
                    unreachable!("chunk must cover the cursor")
                }
            }
        }
    }

    /// Returns a borrowed rope handle.
    ///
    /// # Returns
    /// The internal `ropey::Rope` used for storage.
    pub(crate) fn rope(&self) -> &Rope {
        &self.rope
    }

    /// Returns the current revision of the buffer.
    ///
    /// # Returns
    /// The monotonically wrapping revision counter.
    pub(crate) fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns the content length in characters.
    ///
    /// # Returns
    /// Total Unicode scalar count in the buffer.
    pub(crate) fn len_chars(&self) -> usize {
        self.char_len
    }

    /// Returns the content length in bytes.
    ///
    /// # Returns
    /// Total UTF-8 byte length of the buffer.
    pub(crate) fn len_bytes(&self) -> usize {
        self.rope.len_bytes()
    }

    /// Returns the number of physical lines in the rope.
    ///
    /// # Returns
    /// The rope line count, clamped to at least `1`.
    pub(crate) fn line_count(&self) -> usize {
        self.rope.len_lines().max(1)
    }

    /// Replace the full buffer text with a fresh snapshot.
    pub(crate) fn reset(&mut self, text: &str) {
        self.rope = Rope::from_str(text);
        self.char_len = self.rope.len_chars();
        self.revision = 0;
    }

    /// Convert a global char index into `(line, column)` coordinates.
    ///
    /// # Returns
    /// A tuple of zero-based `(line, column)` with both values clamped to valid bounds.
    pub(crate) fn char_to_line_col(&self, char_index: usize) -> (usize, usize) {
        let clamped = char_index.min(self.char_len);
        let line = line_for_char(&self.rope, clamped);
        let line_start = self.rope.line_to_char(line);
        let col = clamped
            .saturating_sub(line_start)
            .min(self.line_len_chars(line));
        (line, col)
    }

    /// Convert `(line, column)` into a global char index.
    ///
    /// # Arguments
    /// - `line`: Zero-based line index.
    /// - `column`: Zero-based character offset within the line.
    ///
    /// # Returns
    /// A clamped global char index into the buffer.
    pub(crate) fn line_col_to_char(&self, line: usize, column: usize) -> usize {
        if line >= self.line_count() {
            return self.char_len;
        }
        let line_start = self.rope.line_to_char(line);
        line_start + column.min(self.line_len_chars(line))
    }

    /// Returns a line as UTF-8 without its Rope line terminator.
    ///
    /// # Returns
    /// The requested line content without trailing newline markers.
    #[cfg(test)]
    pub(crate) fn line_without_newline(&self, line: usize) -> String {
        let mut out = String::new();
        self.line_without_newline_into(line, &mut out);
        out
    }

    /// Writes a line as UTF-8 without its Rope line terminator into `out`.
    ///
    /// # Arguments
    /// - `line`: Zero-based line index to copy.
    /// - `out`: Destination buffer that is cleared before writing.
    pub(crate) fn line_without_newline_into(&self, line: usize, out: &mut String) {
        out.clear();
        if line >= self.line_count() {
            return;
        }
        let line_slice = self.rope.line(line);
        let keep_chars = self.line_len_chars(line);
        let trimmed = line_slice.slice(..keep_chars);
        out.reserve(trimmed.len_bytes());
        for chunk in trimmed.chunks() {
            out.push_str(chunk);
        }
    }

    /// Returns the character length of a line without its Rope line terminator.
    ///
    /// # Returns
    /// Visible character count for `line`, excluding trailing newline markers.
    pub(crate) fn line_len_chars(&self, line: usize) -> usize {
        if line >= self.line_count() {
            return 0;
        }
        let line_slice = self.rope.line(line);
        let mut len = line_slice.len_chars();
        if len == 0 {
            return 0;
        }
        let last_char = line_slice.char(len - 1);
        if last_char == '\n' {
            len = len.saturating_sub(1);
            if len > 0 && line_slice.char(len - 1) == '\r' {
                len = len.saturating_sub(1);
            }
        } else if matches!(
            last_char,
            '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}'
        ) {
            len = len.saturating_sub(1);
        }
        len
    }

    /// Returns a UTF-8 snapshot for the given char range.
    ///
    /// # Returns
    /// A newly allocated string containing the clamped `range`.
    pub(crate) fn slice_chars(&self, range: Range<usize>) -> String {
        let start = range.start.min(self.char_len);
        let end = range.end.min(self.char_len);
        if start >= end {
            return String::new();
        }
        self.rope.slice(start..end).to_string()
    }

    /// Replace a char range with new text.
    ///
    /// # Arguments
    /// - `range`: Global char range to replace.
    /// - `text`: Replacement UTF-8 text.
    ///
    /// # Returns
    /// `Some(delta)` when a mutation was applied, or `None` when the edit was a no-op/invalid.
    pub(crate) fn replace_char_range(
        &mut self,
        range: Range<usize>,
        text: &str,
    ) -> Option<VirtualEditDelta> {
        let start = range.start.min(self.char_len);
        let end = range.end.min(self.char_len);
        if start > end {
            return None;
        }
        if start == end && text.is_empty() {
            return None;
        }
        let old_end_line = line_for_char(&self.rope, end);
        let start_line = line_for_char(&self.rope, start);
        let removed = end.saturating_sub(start) as isize;
        let inserted = text.chars().count() as isize;
        if start < end {
            self.rope.remove(start..end);
        }
        if !text.is_empty() {
            self.rope.insert(start, text);
        }
        self.char_len = (self.char_len as isize + inserted - removed).max(0) as usize;
        self.revision = self.revision.wrapping_add(1);
        let new_end_line =
            line_for_char(&self.rope, start.saturating_add(inserted.max(0) as usize));
        Some(VirtualEditDelta {
            start_line,
            old_end_line,
            new_end_line,
            char_delta: inserted - removed,
        })
    }
}

impl fmt::Display for RopeBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for chunk in self.rope.chunks() {
            f.write_str(chunk)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_char_conversions_roundtrip_utf8() {
        let buf = RopeBuffer::new("aé\nb");
        let idx = buf.line_col_to_char(0, 2);
        assert_eq!(idx, 2);
        let (line, col) = buf.char_to_line_col(idx);
        assert_eq!((line, col), (0, 2));

        // A single cluster can span more than one rope chunk in either direction.
        let buf = RopeBuffer::new(&format!("ab{}c", "\u{0301}".repeat(1200)));
        assert!(buf.rope().chunks().count() > 1);
        assert_eq!(buf.grapheme_boundary(1, true), 1202);
        assert_eq!(buf.grapheme_boundary(1202, false), 1);
    }

    #[test]
    fn replace_range_returns_delta() {
        let mut buf = RopeBuffer::new("one\ntwo\nthree");
        let delta = buf.replace_char_range(4..7, "dos\nzwei").expect("delta");
        assert_eq!(delta.start_line, 1);
        assert_eq!(delta.old_end_line, 1);
        assert!(delta.new_end_line >= 1);
        assert_eq!(buf.line_without_newline(1), "dos");
        assert_eq!(buf.line_without_newline(2), "zwei");
    }

    #[test]
    fn line_without_newline_into_overwrites_existing_buffer() {
        for separator in [
            "\r", "\n", "\r\n", "\u{b}", "\u{c}", "\u{85}", "\u{2028}", "\u{2029}",
        ] {
            let text = format!("alpha{separator}beta");
            let buf = RopeBuffer::new(&text);
            let mut out = String::from("stale");
            buf.line_without_newline_into(0, &mut out);
            assert_eq!(out, "alpha", "line separator {separator:?}");
            assert_eq!(buf.line_len_chars(0), 5);
            buf.line_without_newline_into(1, &mut out);
            assert_eq!(out, "beta");
            assert_eq!(buf.to_string(), text);
        }
    }

    #[test]
    fn slice_chars_returns_clamped_owned_text() {
        let buf = RopeBuffer::new("alpha\nbéta\ngamma");
        assert_eq!(buf.slice_chars(6..10), "béta");
        assert_eq!(buf.slice_chars(0..5), "alpha");
        assert_eq!(buf.slice_chars(11..usize::MAX), "gamma");
        assert_eq!(buf.slice_chars(6..6), "");
    }

    #[test]
    fn display_matches_buffer_snapshot() {
        let text = format!("{}\n{}\n", "alpha".repeat(64), "beta".repeat(64));
        let buf = RopeBuffer::new(text.as_str());
        assert_eq!(buf.to_string(), text);
    }
}
