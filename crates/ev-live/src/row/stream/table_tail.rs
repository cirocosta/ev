//! A top-level table that grows row by row reads only its last row.
//!
//! A table's row is one line and takes nothing from the rows around it,
//! so the last row and what follows parse under the table's own two head
//! lines as they do in the whole table. The rows before are kept, and
//! what they add to the columns is summed in [`Columns`]. They are built
//! again only when the shape every row carries changes, which is what
//! moves the columns a painter lays out.
//!
//! Text that is not one more row (a blank line, a list item, a lone
//! carriage return) is left to the parse of the whole table: it can end
//! the table, and a link reference definition after it can change a cell.

#![allow(clippy::cast_possible_truncation)]
// a table's rows are far fewer than 2^32.

use std::sync::Arc;

use super::super::blocks::Parsed;
use super::super::columns::Columns;
use super::super::model::{Align, TableShape};
use super::{BlockKind, Role, TextBlock, markdown};

/// The parser fills at most this many missing cells in one table.
const MAX_CELLS: usize = 1 << 18;

pub(super) struct TableTail {
    /// The two head lines, then the rows read last.
    src: String,
    head_len: usize,
    /// The byte of the streamed text where the last row's line starts.
    from: usize,
    /// The table's first row and its last, in the stream's rows.
    first_row: usize,
    last_row: usize,
    aligns: Arc<[Align]>,
    /// The rows before the last one.
    settled: Columns,
    /// What the rows before the last one carry.
    shape: Arc<TableShape>,
    /// The same columns with the current row count and last-row marker.
    ending: Arc<TableShape>,
    /// Whether `shape` is that of `settled` alone.
    shape_is_settled: bool,
}

/// The rows from `last_row` on, and the shape the ones from `first_row` to there
/// must take, if theirs is no longer the table's.
pub(super) struct Step {
    pub first_row: usize,
    pub last_row: usize,
    pub blocks: Vec<TextBlock>,
    pub reshape: Option<Arc<TableShape>>,
}

impl TableTail {
    /// Starts from the parse of the whole table: `src` starts with its
    /// line and `rows` with its rows. A table without a body row is not
    /// worth it yet.
    pub fn seed(src: &str, rows: &[TextBlock], from: usize, first_row: usize) -> Option<Self> {
        let count = rows.iter().take_while(|row| is_row(row)).count();
        let (last, settled) = rows[..count].split_last()?;
        let BlockKind::TableRow { shape: ending, .. } = &last.kind else {
            return None;
        };
        let BlockKind::TableRow { aligns, shape, .. } = &settled.first()?.kind else {
            return None;
        };
        // a quote can contain several tables with no visible row
        // between them. their delimiters break the line-to-row mapping.
        if shape.rows as usize != count || has_lone_return(src) {
            return None;
        }
        // the delimiter line has no row.
        let at = line_start(src, count)?;
        let head_len = line_start(src, 2)?;
        let mut columns = Columns::new(aligns);
        for row in settled {
            columns.add(row);
        }
        Some(Self {
            src: src[..head_len].to_owned(),
            head_len,
            from: from + at,
            first_row,
            last_row: first_row + settled.len(),
            aligns: Arc::clone(aligns),
            settled: columns,
            shape: Arc::clone(shape),
            ending: Arc::clone(ending),
            shape_is_settled: false,
        })
    }

    /// Reads `text` from the last row on. `None` when that is not all
    /// rows of this table: the caller parses the table whole.
    pub fn advance(&mut self, text: &str) -> Option<Step> {
        let new = text.get(self.from..)?;
        if has_lone_return(new) {
            return None;
        }
        self.src.push_str(new);
        let Parsed {
            mut blocks, tops, ..
        } = markdown::parse_unmeasured(&self.src, Role::Answer);

        self.src.truncate(self.head_len);

        // an unfinished line that holds only a pipe is a paragraph until
        // its first cell, and one of spaces is nothing yet.
        let pieces = new.split_inclusive('\n').count();
        let tail = new.rsplit('\n').next().unwrap_or_default();
        let marks = tail.trim_end_matches(' ');
        let begun = usize::from(marks == "|");
        let count = pieces - usize::from(!tail.is_empty() && matches!(marks, "" | "|"));
        let rows = self.last_row - self.first_row + count;
        let is_table = tops.len() == 1 + begun
            && count > 0
            && blocks.len() == 1 + count + begun
            && blocks[..=count].iter().all(is_row)
            && blocks[1 + count..]
                .iter()
                .all(|block| block.kind == BlockKind::Paragraph)
            && rows * self.aligns.len() <= MAX_CELLS;
        if !is_table {
            return None;
        }
        blocks.remove(0);

        for row in &blocks[..count - 1] {
            self.shape_is_settled &= !self.settled.add(row);
        }
        let mut all = self.settled.clone();
        let mut reshape = None;
        let widens = all.add(&blocks[count - 1]);
        if widens || !self.shape_is_settled {
            let shape = all.shape(rows as u32);
            // `last` is off in both.
            if shape != *self.shape {
                self.shape = Arc::new(shape);
                reshape = Some(Arc::clone(&self.shape));
            }
            self.shape_is_settled = !widens;
        }
        // shape equality ignores row count. a new row still needs a new
        // ending, but another token in the same row often does not.
        if reshape.is_some() || self.ending.rows != rows as u32 {
            self.ending = Arc::new(self.shape.ending(rows as u32));
        }
        for (at, block) in blocks[..count].iter_mut().enumerate() {
            let shape = if at + 1 == count {
                &self.ending
            } else {
                &self.shape
            };
            set_shape(block, shape);
            if let BlockKind::TableRow { aligns, .. } = &mut block.kind {
                *aligns = Arc::clone(&self.aligns);
            }
        }
        let step = Step {
            first_row: self.first_row,
            last_row: self.last_row,
            blocks,
            reshape,
        };
        let consumed = line_start(new, count - 1)?;
        // keep room for the active row, but release a large batch once
        // its settled rows no longer have to be parsed.
        let needed = self.head_len + (new.len() - consumed);
        if self.src.capacity() > 64 * 1024 && self.src.capacity() / 4 > needed {
            self.src.shrink_to(needed + 4096);
        }
        self.from += consumed;
        self.last_row += count - 1;
        Some(step)
    }
}

pub(super) fn set_shape(block: &mut TextBlock, to: &Arc<TableShape>) {
    if let BlockKind::TableRow { shape, .. } = &mut block.kind {
        *shape = Arc::clone(to);
    }
}

fn is_row(block: &TextBlock) -> bool {
    matches!(block.kind, BlockKind::TableRow { .. })
}

/// Where line `line` of `src` starts.
fn line_start(src: &str, line: usize) -> Option<usize> {
    match line.checked_sub(1) {
        None => Some(0),
        Some(before) => src.match_indices('\n').nth(before).map(|(at, _)| at + 1),
    }
}

/// Whether a carriage return ends a line by itself, so that the lines
/// are not the ones between line feeds.
fn has_lone_return(src: &str) -> bool {
    src.split('\r').skip(1).any(|tail| !tail.starts_with('\n'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_does_not_keep_its_parser_buffer() {
        let row = format!("{}|1\n", "x".repeat(128));
        let mut text = format!("a|b\n--|--\n{row}");
        let parsed = markdown::parse(&text, Role::Answer);
        let mut tail = TableTail::seed(&text, &parsed.blocks, 0, 0).unwrap();
        text.push_str(&row.repeat(4096));
        tail.advance(&text).unwrap();
        let capacity = tail.src.capacity();
        for _ in 0..8 {
            text.push_str(&row);
            tail.advance(&text).unwrap();
            assert_eq!(tail.src.capacity(), capacity);
            assert!(capacity < 64 * 1024, "{capacity}");
        }
    }

    #[test]
    fn the_last_row_shares_a_shape_until_a_column_or_the_count_changes() {
        fn ending(rows: &[TextBlock]) -> Arc<TableShape> {
            let BlockKind::TableRow { shape, .. } = &rows.last().unwrap().kind else {
                panic!("a table row");
            };
            assert!(shape.last);
            Arc::clone(shape)
        }

        let mut text = String::from("a|b\n--|--\nlongest|1\nsecond|1\nthird|1\nlast|1\nx");
        let parsed = markdown::parse(&text, Role::Answer);
        let mut tail = TableTail::seed(&text, &parsed.blocks, 0, 0).unwrap();
        let initial = ending(&parsed.blocks);
        let mut append = |delta: &str| {
            text.push_str(delta);
            let streamed = ending(&tail.advance(&text).unwrap().blocks);
            let whole = ending(&markdown::parse(&text, Role::Answer).blocks);
            assert_eq!(streamed, whole);
            assert_eq!(streamed.rows, whole.rows);
            streamed
        };
        assert!(Arc::ptr_eq(&initial, &append("y")));
        let wider = append("z-more-text|1");
        assert!(!Arc::ptr_eq(&initial, &wider));
        let next = append("\nx|1");
        assert_eq!(next, wider);
        assert_eq!(next.rows, wider.rows + 1);
        assert_eq!(initial.rows, 6);
    }
}
