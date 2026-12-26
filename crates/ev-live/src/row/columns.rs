//! What a table's columns take, measured one row after another: the
//! [`TableShape`] its rows share.
//!
//! The sums hold a few cells per column, not the rows, so a streamed
//! table keeps them and adds only the rows that are new.

#![allow(clippy::cast_possible_truncation)]
// a cell is far smaller than 4 GiB.

use std::sync::Arc;

use super::candidates::{Offer, Picker, candidate};
use super::markdown::display_width;
use super::model::{
    Align, BlockKind, Candidate, TableColumn, TableShape, TextBlock, blank_cell, numeric_cell,
};

#[derive(Clone)]
struct Column {
    measured: TableColumn,
    /// The widest body cell: its display columns and its text.
    widest: (u32, Arc<str>),
    head: Candidate,
    picker: Picker,
    /// Every body cell so far is blank or numeric.
    only_numbers: bool,
}

impl Column {
    fn new(align: Align) -> Self {
        Self {
            measured: TableColumn {
                align,
                numeric: false,
                width: 0,
                chars: 0,
                prose_width: 0,
            },
            widest: (0, Arc::default()),
            head: Candidate::default(),
            picker: Picker::default(),
            only_numbers: true,
        }
    }

    fn add(&mut self, header: bool, cell: &Offer) -> bool {
        let (text, width) = (cell.text(), cell.width);
        let before = self.measured;
        let column = &mut self.measured;
        column.width = column.width.max(width);
        column.chars = column.chars.max(text.chars().count() as u32);
        if width > column.prose_width && text.split_whitespace().nth(1).is_some() {
            column.prose_width = width;
        }
        if header {
            self.head = candidate(&cell.row.text, &cell.row.spans, cell.cell);
            return true;
        }
        let trimmed = text.trim();
        if self.only_numbers && !blank_cell(trimmed) {
            self.only_numbers = numeric_cell(trimmed);
            column.numeric = self.only_numbers;
        }
        let mut changed = *column != before;
        if width > self.widest.0 {
            self.widest = (width, text.into());
            changed = true;
        }
        self.picker.offer(cell) || changed
    }
}

/// The columns of a table over the rows added so far.
#[derive(Clone)]
pub(super) struct Columns(Vec<Column>);

impl Columns {
    pub fn new(aligns: &[Align]) -> Self {
        Self(aligns.iter().map(|&align| Column::new(align)).collect())
    }

    /// Adds the next row. Returns whether the shape may have changed.
    pub fn add(&mut self, row: &TextBlock) -> bool {
        let BlockKind::TableRow { cells, header, .. } = &row.kind else {
            return false;
        };
        let mut changed = false;
        for (at, cell) in cells.iter().enumerate() {
            if at == self.0.len() {
                self.0.push(Column::new(Align::None));
                changed = true;
            }
            let mut offer = Offer {
                row,
                cell: (cell.start, cell.end),
                width: 0,
            };
            offer.width = display_width(offer.text());
            changed |= self.0[at].add(*header, &offer);
        }
        changed
    }

    /// The shape of the table of `rows` rows.
    pub fn shape(&self, rows: u32) -> TableShape {
        let columns = &self.0;
        TableShape {
            columns: columns.iter().map(|c| c.measured).collect(),
            widest: columns.iter().map(|c| Arc::clone(&c.widest.1)).collect(),
            heads: columns.iter().map(|c| c.head.clone()).collect(),
            candidates: columns.iter().map(|c| c.picker.finish()).collect(),
            rows,
            last: false,
        }
    }
}
