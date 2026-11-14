//! `Tree::diff`: the changed regions between two snapshots.
//!
//! Subtrees that are the same `Arc` are skipped. Where two lists of
//! nodes differ, the walk matches shared nodes in order, and only the
//! runs between matches are expanded one level and compared again, down
//! to the leaves, where items are compared with the caller's `same` and
//! realigned by a short search after an insert or a removal. Cost is
//! O(changed * log n), whatever the number of snapshots in between.

use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

use super::{Kid, Node, Tree};

/// One region where `old` was replaced by `new`: the old range of the
/// older tree and the new range of the newer one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub old: Range<usize>,
    pub new: Range<usize>,
}

/// The most nodes one expanded run holds.
const KIDS: usize = 64;
/// The most items one run of leaves holds.
const ITEMS: usize = 256;
/// How far to look for the next match after a mismatch.
const SEARCH: usize = 48;

type Refs<'a, T> = &'a [&'a Kid<T>];

/// What a diff cost, for tests and perf cases.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Stats {
    /// Nodes compared in lists.
    pub visited: usize,
    /// Calls of the caller's `same`.
    pub compared: usize,
}

struct Differ<'f, T, S, C> {
    same: &'f S,
    change: &'f mut C,
    pending: Option<Change>,
    stats: Stats,
    _items: std::marker::PhantomData<fn(&T)>,
}

impl<T: Clone> Tree<T> {
    /// Calls `change` for each maximal changed region between `old` and
    /// `self`, in ascending order, skipping subtrees that are the same
    /// `Arc`. Cost is O(changed * log n), whatever the number of
    /// snapshots between the two. It allocates nothing. Applying the
    /// changes to `old`, taking each `new` range from `self`, gives
    /// `self`.
    pub fn diff(&self, old: &Tree<T>, same: impl Fn(&T, &T) -> bool, change: impl FnMut(Change)) {
        self.diff_stats(old, same, change);
    }

    pub(crate) fn diff_stats(
        &self,
        old: &Tree<T>,
        same: impl Fn(&T, &T) -> bool,
        mut change: impl FnMut(Change),
    ) -> Stats {
        let mut differ = Differ {
            same: &same,
            change: &mut change,
            pending: None,
            stats: Stats::default(),
            _items: std::marker::PhantomData,
        };
        match (&self.root, &old.root) {
            (None, None) => {}
            (Some(_), None) => differ.emit(0..0, 0..self.len),
            (None, Some(_)) => differ.emit(0..old.len, 0..0),
            (Some(new_root), Some(old_root)) => {
                if !Arc::ptr_eq(new_root, old_root) {
                    let old_kid = Kid {
                        len: old.len,
                        node: Arc::clone(old_root),
                    };
                    let new_kid = Kid {
                        len: self.len,
                        node: Arc::clone(new_root),
                    };
                    differ.unify(
                        &[&old_kid],
                        old_root.height(),
                        &[&new_kid],
                        new_root.height(),
                    );
                }
            }
        }
        differ.flush();
        differ.stats
    }
}

fn total<T>(run: Refs<'_, T>) -> usize {
    run.iter().map(|kid| kid.len).sum()
}

/// Copies the kids of every branch in `run` into `out`; `None` when they
/// do not fit.
fn expand<'a, T>(run: Refs<'a, T>, out: &mut [&'a Kid<T>; KIDS]) -> Option<usize> {
    let mut n = 0;
    for kid in run {
        let Node::Branch(b) = &*kid.node else {
            return None;
        };
        for child in &b.kids {
            *out.get_mut(n)? = child;
            n += 1;
        }
    }
    Some(n)
}

/// Copies the items of every leaf in `run` into `out`.
fn items_of<'a, T>(run: Refs<'a, T>, out: &mut [&'a T; ITEMS]) -> Option<usize> {
    let mut n = 0;
    for kid in run {
        let Node::Leaf(items) = &*kid.node else {
            return None;
        };
        for item in items {
            *out.get_mut(n)? = item;
            n += 1;
        }
    }
    Some(n)
}

impl<T, S: Fn(&T, &T) -> bool, C: FnMut(Change)> Differ<'_, T, S, C> {
    fn emit(&mut self, old: Range<usize>, new: Range<usize>) {
        if old.is_empty() && new.is_empty() {
            return;
        }
        if let Some(pending) = &mut self.pending
            && pending.old.end == old.start
            && pending.new.end == new.start
        {
            pending.old.end = old.end;
            pending.new.end = new.end;
            return;
        }
        self.flush();
        self.pending = Some(Change { old, new });
    }

    fn flush(&mut self) {
        if let Some(change) = self.pending.take() {
            (self.change)(change);
        }
    }

    fn same(&mut self, a: &T, b: &T) -> bool {
        self.stats.compared += 1;
        (self.same)(a, b)
    }

    /// Brings two lists of nodes of different heights to one height by
    /// expanding the taller, then compares them.
    fn unify(&mut self, old: Refs<'_, T>, ho: u8, new: Refs<'_, T>, hn: u8) {
        match ho.cmp(&hn) {
            Ordering::Equal => self.lists(old, new, ho, 0, 0),
            Ordering::Greater => {
                let mut buf: [&Kid<T>; KIDS] = [old[0]; KIDS];
                match expand(old, &mut buf) {
                    Some(n) => self.unify(&buf[..n], ho - 1, new, hn),
                    None => self.emit(0..total(old), 0..total(new)),
                }
            }
            Ordering::Less => {
                let mut buf: [&Kid<T>; KIDS] = [new[0]; KIDS];
                match expand(new, &mut buf) {
                    Some(n) => self.unify(old, ho, &buf[..n], hn - 1),
                    None => self.emit(0..total(old), 0..total(new)),
                }
            }
        }
    }

    /// Compares two lists of nodes of height `h` that start at item `po`
    /// of the old tree and `pn` of the new one.
    fn lists(&mut self, old: Refs<'_, T>, new: Refs<'_, T>, h: u8, mut po: usize, mut pn: usize) {
        self.stats.visited += old.len() + new.len();
        let (mut from_old, mut from_new) = (0, 0);
        while from_old < old.len() || from_new < new.len() {
            if from_old < old.len()
                && from_new < new.len()
                && Arc::ptr_eq(&old[from_old].node, &new[from_new].node)
            {
                po += old[from_old].len;
                pn += new[from_new].len;
                (from_old, from_new) = (from_old + 1, from_new + 1);
                continue;
            }
            // the next node both lists share bounds the run that differs.
            let (to_old, to_new) = anchor(old, new, from_old, from_new);
            let (run_old, run_new) = (&old[from_old..to_old], &new[from_new..to_new]);
            self.run(run_old, run_new, h, po, pn);
            po += total(run_old);
            pn += total(run_new);
            (from_old, from_new) = (to_old, to_new);
        }
    }

    /// One run of unmatched nodes on each side: expand it one level and
    /// compare again, or at the leaves compare items.
    fn run(&mut self, old: Refs<'_, T>, new: Refs<'_, T>, h: u8, po: usize, pn: usize) {
        let (so, sn) = (total(old), total(new));
        let coarse = (po..po + so, pn..pn + sn);
        if old.is_empty() || new.is_empty() {
            self.emit(coarse.0, coarse.1);
        } else if h == 0 {
            let (Some(seed_old), Some(seed_new)) = (first_item(old), first_item(new)) else {
                return self.emit(coarse.0, coarse.1);
            };
            let (mut a, mut b) = ([seed_old; ITEMS], [seed_new; ITEMS]);
            match (items_of(old, &mut a), items_of(new, &mut b)) {
                (Some(na), Some(nb)) => self.items(&a[..na], &b[..nb], po, pn),
                _ => self.emit(coarse.0, coarse.1),
            }
        } else {
            let mut a: [&Kid<T>; KIDS] = [old[0]; KIDS];
            let mut b: [&Kid<T>; KIDS] = [new[0]; KIDS];
            match (expand(old, &mut a), expand(new, &mut b)) {
                (Some(na), Some(nb)) => self.lists(&a[..na], &b[..nb], h - 1, po, pn),
                _ => self.emit(coarse.0, coarse.1),
            }
        }
    }

    /// Compares two item runs with `same`. After a mismatch it looks for
    /// the nearest pair of equal items, which tells a replacement from an
    /// insert or a removal.
    fn items(&mut self, a: &[&T], b: &[&T], po: usize, pn: usize) {
        let (mut x, mut y) = (0, 0);
        while x < a.len() || y < b.len() {
            if x < a.len() && y < b.len() && self.same(a[x], b[y]) {
                (x, y) = (x + 1, y + 1);
                continue;
            }
            let (dx, dy) = self.resync(a, b, x, y);
            self.emit(po + x..po + x + dx, pn + y..pn + y + dy);
            (x, y) = (x + dx, y + dy);
        }
    }

    /// How many items to skip on each side to reach equal items, the
    /// fewest in total; the rest of both runs when none is near.
    fn resync(&mut self, a: &[&T], b: &[&T], x: usize, y: usize) -> (usize, usize) {
        let (left_a, left_b) = (a.len() - x, b.len() - y);
        for skip in 1..=(left_a + left_b).min(SEARCH) {
            for dx in 0..=skip.min(left_a) {
                let dy = skip - dx;
                if dy > left_b {
                    continue;
                }
                let (ax, by) = (x + dx, y + dy);
                if (ax == a.len() && by == b.len())
                    || (ax < a.len() && by < b.len() && self.same(a[ax], b[by]))
                {
                    return (dx, dy);
                }
            }
        }
        (left_a, left_b)
    }
}

/// The first node of `old` that also appears in `new` at or after the
/// given starts, as a pair of indexes, or the ends of both lists.
fn anchor<T>(
    old: Refs<'_, T>,
    new: Refs<'_, T>,
    from_old: usize,
    from_new: usize,
) -> (usize, usize) {
    for (at_old, kid) in old.iter().enumerate().skip(from_old) {
        for (at_new, other) in new.iter().enumerate().skip(from_new) {
            if Arc::ptr_eq(&kid.node, &other.node) {
                return (at_old, at_new);
            }
        }
    }
    (old.len(), new.len())
}

fn first_item<T>(run: Refs<'_, T>) -> Option<&T> {
    run.iter().find_map(|kid| match &*kid.node {
        Node::Leaf(items) => items.first(),
        Node::Branch(_) => None,
    })
}
