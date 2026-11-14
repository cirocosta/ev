//! The feed's rows: a session snapshot's tree of rows as a `RowList` for a
//! surface, and the changes between two snapshots as the surface's
//! `Change`s.
//!
//! Folds are the reader's local state, so they live here and not in the
//! snapshot: the list carries the set of row ids the reader opened, and a
//! row's revision for the surface includes whether it is open. Toggling a
//! fold hands the surface one changed row; the surface prepares it again
//! while the old chunk stays on screen, in the same frame, with no round
//! trip to the data plane.
//!
//! Whether a row can fold depends on the shape of `RowBody`; that is
//! decided in [`super::paint::foldable`], the one place that reads it.

use std::sync::Arc;

use ev_live::{Row as LiveRow, RowBody, Tree};
use ev_ui::surface::{Change, Row, RowList};
use rustc_hash::FxHashSet;

use super::paint::foldable;

/// A row as the surface and its painter see it.
#[derive(Clone)]
pub struct FeedRow {
    row: LiveRow,
    open: bool,
}

impl FeedRow {
    /// The row's content.
    pub fn body(&self) -> &RowBody {
        &self.row.body
    }

    /// The row's id in the data plane.
    pub fn row_id(&self) -> u64 {
        self.row.id.0
    }

    /// The reader opened the row.
    pub fn open(&self) -> bool {
        self.open
    }
}

impl Row for FeedRow {
    fn id(&self) -> u64 {
        self.row.id.0
    }

    fn rev(&self) -> u32 {
        // the data plane raises `rev` whenever a body changes; the fold
        // state is one more bit of what the painter draws
        self.row.rev.wrapping_mul(2) | u32::from(self.open)
    }

    fn depth(&self) -> u8 {
        self.row.depth
    }
}

/// A session's rows and the folds of the reader.
#[derive(Clone)]
pub struct FeedList {
    rows: Tree<LiveRow>,
    open: Arc<FxHashSet<u64>>,
}

impl FeedList {
    /// A list over `rows` with these rows open.
    pub fn new(rows: Tree<LiveRow>, open: Arc<FxHashSet<u64>>) -> Self {
        Self { rows, open }
    }

    /// The same folds over newer rows.
    #[must_use]
    pub fn with_rows(&self, rows: Tree<LiveRow>) -> Self {
        Self {
            rows,
            open: Arc::clone(&self.open),
        }
    }

    /// The rows.
    pub fn rows(&self) -> &Tree<LiveRow> {
        &self.rows
    }

    /// The ids of the rows the reader opened.
    pub fn open_ids(&self) -> &Arc<FxHashSet<u64>> {
        &self.open
    }

    /// The list with the fold of `id` set to `open`, or `None` when it
    /// already is.
    #[must_use]
    pub fn with_open(&self, id: u64, open: bool) -> Option<Self> {
        if self.open.contains(&id) == open {
            return None;
        }
        let mut set = (*self.open).clone();
        if open {
            set.insert(id);
        } else {
            set.remove(&id);
        }
        Some(Self {
            rows: self.rows.clone(),
            open: Arc::new(set),
        })
    }

    /// Whether the row at `index` can fold, and its id.
    pub fn foldable_at(&self, index: usize) -> Option<u64> {
        let row = self.rows.get(index)?;
        foldable(&row.body).then_some(row.id.0)
    }
}

impl RowList for FeedList {
    type Row = FeedRow;

    fn len(&self) -> usize {
        self.rows.len()
    }

    fn get(&self, index: usize) -> Option<FeedRow> {
        let row = self.rows.get(index)?;
        Some(FeedRow {
            open: self.open.contains(&row.id.0),
            row: row.clone(),
        })
    }
}

/// What differs between two row trees, as changes for `Surface::set_rows`,
/// pushed onto `out`. `Tree::diff` skips every subtree the snapshots
/// share, so the cost is what changed, not the length of the session.
pub fn diff(old: &Tree<LiveRow>, new: &Tree<LiveRow>, out: &mut Vec<Change>) {
    out.clear();
    new.diff(old, LiveRow::same, |change| {
        out.push(Change {
            old: change.old,
            new: change.new,
        });
    });
}

/// The change that says one row, at `index`, differs: a fold toggled.
pub fn one(index: usize) -> Change {
    Change {
        old: index..index + 1,
        new: index..index + 1,
    }
}
