//! Folds. A folded row hides every following row that is deeper than it,
//! up to the next row at its depth or shallower; folds nest. The fold state
//! is a set of row ids kept by the surface, so it survives snapshots, and
//! it applies to rows that arrive later.
//!
//! The index keeps, per row, how many folds hide it (its cover count).
//! Toggling a fold adds or removes one cover over the fold's range, which
//! costs O(log m + chunk size + chunks covered): no work per hidden row and
//! none on chunks. A snapshot that inserts or removes rows rewrites the
//! covers of the changed rows, and of the rows after them while those are
//! deeper than the shallowest changed row, because only they can have
//! gained or lost an ancestor.

use super::state::Surface;
use super::{Prepare, RowList};

impl<L: RowList, P: Prepare<Row = L::Row>> Surface<L, P> {
    /// Folds or unfolds a row. A fold hides the rows after it that are
    /// deeper. When the anchor row becomes hidden, the folded row takes
    /// over as the anchor.
    pub fn set_folded(&mut self, id: u64, folded: bool) {
        let changed = if folded {
            self.folded.insert(id)
        } else {
            self.folded.remove(&id)
        };
        if !changed {
            return;
        }
        let Some(at) = self.index.find(id) else {
            return;
        };
        let scroll_before = self.resolve_scroll();
        let depth = self.index.get(at).map_or(0, |r| r.depth);
        let end = self.index.next_shallow(at, depth);
        self.index
            .add_cover(at + 1..end, if folded { 1 } else { -1 });
        self.hand_over_to_fold(scroll_before);
        self.touch();
    }

    /// True when the row is folded, whether or not it is in the list.
    pub fn is_folded(&self, id: u64) -> bool {
        self.folded.contains(&id)
    }

    /// Rewrites the covers of `inserted` rows at `start` and of the rows
    /// after them that the change can affect. `min_depth` is the shallowest
    /// row that came or went.
    pub(super) fn recompute_covers(&mut self, start: usize, inserted: usize, min_depth: u8) {
        let len = self.index.len();
        if len == 0 || start >= len {
            return;
        }
        let mut end = start + inserted;
        if min_depth < u8::MAX && end < len {
            // rows after the change are affected while they are deeper than
            // the shallowest row that came or went
            let first_deep = self.index.get(end).is_some_and(|r| r.depth > min_depth);
            end = if first_deep {
                self.index.next_shallow(end, min_depth)
            } else {
                end
            };
        }
        if end <= start {
            return;
        }
        // the open ancestors of the first row: its predecessor and that
        // row's parents, root first, with the covers their children inherit
        let mut open = std::mem::take(&mut self.open);
        open.clear();
        if start > 0 {
            let mut at = Some(start - 1);
            while let Some(i) = at {
                if let Some(row) = self.index.get(i) {
                    let own = u16::from(self.folded.contains(&row.id));
                    open.push((row.depth, self.index.cover(i) + own));
                }
                at = self.index.parent(i);
            }
            open.reverse();
        }
        let folded = &self.folded;
        self.index.rewrite_covers(start..end, |_, id, depth| {
            while open.last().is_some_and(|&(d, _)| d >= depth) {
                open.pop();
            }
            let cover = open.last().map_or(0, |&(_, c)| c);
            open.push((depth, cover + u16::from(folded.contains(&id))));
            cover
        });
        self.open = open;
    }
}
