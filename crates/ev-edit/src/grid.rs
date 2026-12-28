//! The editor's text grid: display columns, line maps and soft-wrap rows.
//!
//! Code is drawn in a monospace font, so a position in a line is a column
//! and a column is a fixed number of pixels. Everything the view needs to
//! place a caret, a selection or a click is column arithmetic, and only the
//! glyphs that are in view are ever shaped. A character's width is its
//! Unicode width (0 for a combining mark, 2 for a wide character) and a tab
//! reaches the next multiple of [`TAB`] columns.
//!
//! # Soft wrap
//!
//! With a wrap width of `W` columns, row `r` of a line holds the characters
//! that start in columns `r * W .. (r + 1) * W`; a wide character that starts
//! in the last column hangs over the edge and is clipped. A line has
//! `last_start_col / W + 1` rows. The rule makes a row's first byte a
//! lookup by column, not a scan from the line's start.
//!
//! # Long lines
//!
//! A [`LineMap`] scans its line once, a text chunk at a time. A chunk of
//! plain ASCII costs one vectorized pass, so a 1 MiB line maps in about a
//! tenth of a millisecond, and the scan leaves a checkpoint (byte, column)
//! per chunk. Later lookups binary-search the checkpoints and scan at most
//! one chunk.

use unicode_width::UnicodeWidthChar;

use crate::buffer::Buffer;

/// Columns between tab stops.
pub const TAB: usize = 4;
/// Columns of a cell when lines do not wrap: a long line is drawn in cells
/// of this width, and only those near the view are shaped.
pub const BLOCK: usize = 256;
/// Lines longer than this (bytes) keep checkpoints.
const CHECKPOINTS_FROM: usize = 2048;

/// The width of `c` in columns when it starts at column `col`.
pub fn char_cols(c: char, col: usize) -> usize {
    match c {
        '\t' => TAB - col % TAB,
        '\0'..='\u{1f}' | '\u{7f}' => 1,
        _ => UnicodeWidthChar::width(c).unwrap_or(1),
    }
}

/// Whether every byte of `text` is a printable ASCII byte: then each is one
/// column.
fn plain(text: &str) -> bool {
    text.bytes().all(|b| (0x20..0x7f).contains(&b))
}

/// The columns `text` spans when it starts at column `col`.
pub fn advance(text: &str, col: usize) -> usize {
    if plain(text) {
        return col + text.len();
    }
    text.chars().fold(col, |c, ch| c + char_cols(ch, c))
}

/// Where a line's characters start, as columns; see the module comment.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LineMap {
    /// Where the line's text starts, in bytes.
    pub start: usize,
    /// Where it ends, before its terminator.
    pub end: usize,
    /// The columns the line spans.
    pub cols: usize,
    /// The column the last character starts at.
    pub last_col: usize,
    /// (byte from `start`, column) at the start of chunks.
    checkpoints: Vec<(u32, u32)>,
}

impl LineMap {
    /// Maps line `line` of `buf`.
    pub fn build(buf: &Buffer, line: usize) -> Self {
        let start = buf.line_start(line);
        let end = buf.line_end(line);
        let mut map = LineMap {
            start,
            end,
            ..LineMap::default()
        };
        let keep = end - start > CHECKPOINTS_FROM;
        let mut col = 0usize;
        let mut at = start;
        let snapshot_chunks = buf;
        while at < end {
            let piece = snapshot_chunks.chunk_piece(at, end);
            if piece.is_empty() {
                break;
            }
            if keep {
                map.checkpoints.push((
                    u32::try_from(at - start).unwrap_or(u32::MAX),
                    u32::try_from(col).unwrap_or(u32::MAX),
                ));
            }
            if plain(piece) {
                map.last_col = col + piece.len() - 1;
                col += piece.len();
            } else {
                for c in piece.chars() {
                    map.last_col = col;
                    col += char_cols(c, col);
                }
            }
            at += piece.len();
        }
        map.cols = col;
        map
    }

    /// The first character whose start column is at least `col`: its byte
    /// offset in the buffer and its column. The line's end past the last
    /// character.
    pub fn byte_at_col(&self, buf: &Buffer, col: usize) -> (usize, usize) {
        if col == 0 {
            return (self.start, 0);
        }
        let (mut at, mut c) = (self.start, 0usize);
        let i = self
            .checkpoints
            .partition_point(|&(_, ck)| (ck as usize) <= col);
        if i > 0 {
            let (b, ck) = self.checkpoints[i - 1];
            at = self.start + b as usize;
            c = ck as usize;
        }
        while at < self.end && c < col {
            let piece = buf.chunk_piece(at, self.end);
            if piece.is_empty() {
                break;
            }
            if plain(piece) && c + piece.len() <= col {
                c += piece.len();
                at += piece.len();
                continue;
            }
            if plain(piece) {
                let take = col - c;
                return (at + take, col);
            }
            for ch in piece.chars() {
                if c >= col {
                    return (at, c);
                }
                c += char_cols(ch, c);
                at += ch.len_utf8();
            }
        }
        (at.min(self.end), c)
    }

    /// The column of byte `offset` (a position in the line): the start of
    /// the character there, or the line's width at its end.
    pub fn col_at_byte(&self, buf: &Buffer, offset: usize) -> usize {
        self.column_at(buf, offset.clamp(self.start, self.end), None)
    }

    /// Maps successive byte offsets on this line, starting from the previous
    /// exact column when it is nearer than the stock chunk checkpoint.
    /// A backward request falls back to the usual lookup.
    pub(crate) fn col_at_byte_after(
        &self,
        buf: &Buffer,
        offset: usize,
        previous: &mut Option<(usize, usize)>,
    ) -> usize {
        let offset = offset.clamp(self.start, self.end);
        let col = self.column_at(buf, offset, *previous);
        *previous = Some((offset, col));
        col
    }

    fn column_at(&self, buf: &Buffer, offset: usize, previous: Option<(usize, usize)>) -> usize {
        if offset == self.end {
            return self.cols;
        }
        let rel = offset - self.start;
        let i = self
            .checkpoints
            .partition_point(|&(b, _)| (b as usize) <= rel);
        let (mut at, mut col) = (self.start, 0usize);
        if i > 0 {
            let (b, c) = self.checkpoints[i - 1];
            at += b as usize;
            col = c as usize;
        }
        if let Some((byte, column)) = previous
            && (at..=offset).contains(&byte)
        {
            at = byte;
            col = column;
        }
        while at < offset {
            let piece = buf.chunk_piece(at, offset);
            if piece.is_empty() {
                break;
            }
            if plain(piece) {
                col += piece.len();
            } else {
                for c in piece.chars() {
                    col += char_cols(c, col);
                }
            }
            at += piece.len();
        }
        col
    }

    /// Rows of the line at a wrap width of `wrap` columns (1 without wrap).
    pub fn rows(&self, wrap: Option<usize>) -> usize {
        match wrap {
            Some(w) => self.last_col / w.max(1) + 1,
            None => 1,
        }
    }

    /// The row a column falls on, and the column inside the row. A caret at
    /// the very end of a line that ends exactly at a row's edge stays at the
    /// end of that row.
    pub fn row_col(&self, col: usize, wrap: Option<usize>) -> (usize, usize) {
        match wrap {
            Some(w) => {
                let w = w.max(1);
                let row = (col / w).min(self.rows(wrap) - 1);
                (row, col - row * w)
            }
            None => (0, col),
        }
    }
}

#[cfg(test)]
#[allow(clippy::assert_is_empty, clippy::format_collect)]
mod tests {
    use super::*;

    #[test]
    fn widths_follow_tabs_marks_and_wide_characters() {
        assert_eq!(advance("ab", 0), 2);
        assert_eq!(advance("a\tb", 0), 5);
        assert_eq!(advance("\t", 3), 4);
        assert_eq!(advance("e\u{301}", 0), 1);
        assert_eq!(advance("\u{4e2d}\u{6587}", 0), 4);
    }

    #[test]
    fn a_line_map_finds_columns_and_bytes_both_ways() {
        let buf = Buffer::new("x\n\tab\u{4e2d}c é\nlast");
        let map = LineMap::build(&buf, 1);
        // tab (4) a b wide(2) c space e-acute
        assert_eq!(map.cols, 4 + 2 + 2 + 1 + 1 + 1);
        let (byte, col) = map.byte_at_col(&buf, 5);
        assert_eq!((byte - map.start, col), (2, 5));
        assert_eq!(map.col_at_byte(&buf, map.start + 1), 4);
        // a column inside the wide character lands on the next start
        let (byte, col) = map.byte_at_col(&buf, 7);
        assert_eq!(col, 8);
        assert_eq!(&buf.slice(byte..byte + 1), "c");
        assert_eq!(map.byte_at_col(&buf, 99).0, map.end);
        assert_eq!(map.col_at_byte(&buf, map.end), map.cols);
    }

    #[test]
    fn rows_follow_the_wrap_width() {
        let buf = Buffer::new(&"a".repeat(25));
        let map = LineMap::build(&buf, 0);
        assert_eq!(map.rows(None), 1);
        assert_eq!(map.rows(Some(10)), 3);
        assert_eq!(map.rows(Some(25)), 1);
        assert_eq!(map.rows(Some(24)), 2);
        assert_eq!(map.row_col(25, Some(25)), (0, 25));
        assert_eq!(map.row_col(12, Some(10)), (1, 2));
        let empty = LineMap::build(&Buffer::new(""), 0);
        assert_eq!((empty.cols, empty.rows(Some(5))), (0, 1));
    }

    #[test]
    fn a_mebibyte_line_maps_fast_and_looks_up_by_checkpoint() {
        let text = "abcdefghij".repeat(100_000);
        let buf = Buffer::new(&text);
        let t = std::time::Instant::now();
        let map = LineMap::build(&buf, 0);
        let build = t.elapsed();
        assert_eq!(map.cols, 1_000_000);
        let t = std::time::Instant::now();
        let (byte, col) = map.byte_at_col(&buf, 654_321);
        assert_eq!((byte, col), (654_321, 654_321));
        assert_eq!(map.col_at_byte(&buf, 777_777), 777_777);
        println!(
            "1 MiB line map: build {build:?}, two lookups {:?}",
            t.elapsed()
        );
    }

    #[test]
    fn successive_columns_match_independent_lookup_across_chunks_and_gaps() {
        let content = format!(
            "{}{}{}",
            "aé\t界e\u{301}\u{7f}".repeat(900),
            "\u{301}".repeat(4096),
            "x\tyé"
        );
        let doc = format!("header\n{content}\r\nlast");
        let buf = Buffer::new(&doc);
        let map = LineMap::build(&buf, 1);
        let offsets: Vec<_> = content
            .char_indices()
            .map(|(i, _)| map.start + i)
            .chain(std::iter::once(map.end))
            .collect();
        let mut cursor = None;
        for &offset in offsets
            .iter()
            .chain(offsets.iter().rev())
            .chain(offsets.iter().step_by(137))
        {
            let expected = map.col_at_byte(&buf, offset);
            assert_eq!(map.col_at_byte_after(&buf, offset, &mut cursor), expected);
            assert_eq!(map.col_at_byte_after(&buf, offset, &mut cursor), expected);
        }
        // A large gap must still start from the usual nearer checkpoint.
        for offset in [map.start, map.end - 5, map.start + 1, map.end, map.end + 1] {
            assert_eq!(
                map.col_at_byte_after(&buf, offset, &mut cursor),
                map.col_at_byte(&buf, offset)
            );
        }
    }
}
