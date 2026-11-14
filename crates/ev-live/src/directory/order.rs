//! The slow path of the directory: sort every session, nest children
//! under parents, and edit the published rows to match by identity.

use std::ops::Range;
use std::sync::Arc;

use rustc_hash::FxHashMap;

use super::{Directory, SessionKey, Summary, sibling_order};
use crate::tree::Tree;

const NONE: u32 = u32::MAX;

impl Directory {
    /// Sorts all sessions, fixes their depths, and edits the rows in
    /// place so unchanged runs keep their nodes.
    pub(super) fn reorder(&mut self) {
        self.reorders += 1;
        let target = self.sorted();
        sync(&mut self.rows, &target);
    }

    /// The rows in path order, with each depth from the parent chain.
    /// The map takes the summaries whose depth changed.
    fn sorted(&mut self) -> Vec<Arc<Summary>> {
        let mut all: Vec<Arc<Summary>> = self
            .by_key
            .values()
            .map(|entry| Arc::clone(&entry.summary))
            .collect();
        all.sort_unstable_by(|a, b| sibling_order(a, b));
        let index: FxHashMap<&SessionKey, u32> = all
            .iter()
            .zip(0u32..)
            .map(|(summary, at)| (&summary.key, at))
            .collect();
        // children as linked lists in sorted order.
        let n = all.len();
        let (mut first, mut last, mut next) = (vec![NONE; n], vec![NONE; n], vec![NONE; n]);
        let mut roots = Vec::new();
        for (at, summary) in (0u32..).zip(&all) {
            let parent = summary
                .parent
                .as_ref()
                .and_then(|key| index.get(key))
                .copied()
                .filter(|parent| *parent != at);
            match parent {
                Some(parent) => {
                    let parent = parent as usize;
                    if last[parent] == NONE {
                        first[parent] = at;
                    } else {
                        next[last[parent] as usize] = at;
                    }
                    last[parent] = at;
                }
                None => roots.push(at),
            }
        }
        let mut walk = Walk {
            all: &all,
            first: &first,
            next: &next,
            visited: vec![false; n],
            out: Vec::with_capacity(n),
            fixed: Vec::new(),
            stack: Vec::new(),
        };
        for root in roots {
            walk.from(root);
        }
        // what no root reaches is a parent cycle: the sorted order makes
        // its first member a root.
        for at in 0..all.len() {
            walk.from(u32::try_from(at).unwrap_or(NONE));
        }
        let Walk { out, fixed, .. } = walk;
        for moved in fixed {
            if let Some(entry) = self.by_key.get_mut(&moved.key) {
                entry.summary = moved;
            }
        }
        out
    }
}

/// A depth-first walk over the children lists.
struct Walk<'a> {
    all: &'a [Arc<Summary>],
    first: &'a [u32],
    next: &'a [u32],
    visited: Vec<bool>,
    out: Vec<Arc<Summary>>,
    /// Summaries rebuilt because their depth changed.
    fixed: Vec<Arc<Summary>>,
    stack: Vec<(u32, u8)>,
}

impl Walk<'_> {
    /// Emits a node once; false when it was seen.
    fn visit(&mut self, at: u32, depth: u8) -> bool {
        if std::mem::replace(&mut self.visited[at as usize], true) {
            return false;
        }
        let summary = &self.all[at as usize];
        if summary.depth == depth {
            self.out.push(Arc::clone(summary));
        } else {
            let moved = Arc::new(Summary {
                depth,
                ..(**summary).clone()
            });
            self.fixed.push(Arc::clone(&moved));
            self.out.push(moved);
        }
        true
    }

    /// Emits `root` and its descendants, each child list in order.
    fn from(&mut self, root: u32) {
        if root == NONE || !self.visit(root, 0) {
            return;
        }
        self.stack.push((self.first[root as usize], 1));
        while let Some(top) = self.stack.last_mut() {
            let (cursor, depth) = *top;
            if cursor == NONE {
                self.stack.pop();
                continue;
            }
            top.0 = self.next[cursor as usize];
            if self.visit(cursor, depth) {
                self.stack
                    .push((self.first[cursor as usize], depth.saturating_add(1)));
            }
        }
    }
}

/// Edits `rows` into `target`, matching rows by identity: a row that is
/// still in `target` after the rows kept so far stays, the rest are
/// removed, and what `target` has between kept rows is inserted.
fn sync(rows: &mut Tree<Arc<Summary>>, target: &[Arc<Summary>]) {
    if rows.is_empty() {
        *rows = target.iter().cloned().collect();
        return;
    }
    let position: FxHashMap<*const Summary, usize> = target
        .iter()
        .enumerate()
        .map(|(at, summary)| (Arc::as_ptr(summary), at))
        .collect();
    let mut edits: Vec<(Range<usize>, Range<usize>)> = Vec::new();
    let edit =
        |edits: &mut Vec<(Range<usize>, Range<usize>)>, old: Range<usize>, new: Range<usize>| {
            if let Some((last_old, last_new)) = edits.last_mut()
                && last_old.end == old.start
                && last_new.end == new.start
            {
                last_old.end = old.end;
                last_new.end = new.end;
            } else {
                edits.push((old, new));
            }
        };
    let mut want = 0;
    for (at, row) in rows.iter().enumerate() {
        match position.get(&Arc::as_ptr(row)) {
            Some(&found) if found >= want => {
                if found > want {
                    edit(&mut edits, at..at, want..found);
                }
                want = found + 1;
            }
            // gone, or moved: its new copy was or will be inserted.
            _ => edit(&mut edits, at..at + 1, want..want),
        }
    }
    if want < target.len() {
        edit(&mut edits, rows.len()..rows.len(), want..target.len());
    }
    // from the back, so earlier ranges stay valid.
    for (old, new) in edits.into_iter().rev() {
        rows.splice(old, target[new].iter().cloned());
    }
}
