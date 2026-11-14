//! `Tree::diff`: the changed regions between two snapshots.
//!
//! Subtrees that are the same `Arc` are skipped. Where two lists of
//! nodes differ, the walk matches shared nodes in order, and only the
//! runs between matches are expanded one level and compared again, down
//! to the leaves, where items are compared with the caller's `same` and
//! realigned by a short search after an insert or a removal. Runs with
//! as many nodes on each side are compared node by node. Cost is
//! O(changed * log n), whatever the number of snapshots in between.

use std::cmp::Ordering;
use std::ops::Range;
use std::sync::Arc;

use super::{Kid, MAX, Node, Tree};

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
    /// snapshots between the two. It does not allocate for edits of a few
    /// nodes (see the module doc for the limit). Applying the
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

/// Calls `f` with the kids of every branch in `run`, on the stack when
/// they fit and in a vector when a long run does not.
fn with_kids<T, R>(run: Refs<'_, T>, f: impl FnOnce(Refs<'_, T>) -> R) -> R {
    let all = || {
        run.iter().flat_map(|kid| match &*kid.node {
            Node::Branch(b) => b.kids.iter(),
            Node::Leaf(_) => [].iter(),
        })
    };
    let mut buf = [run[0]; KIDS];
    let mut n = 0;
    for (slot, kid) in buf.iter_mut().zip(all()) {
        *slot = kid;
        n += 1;
    }
    if all().nth(KIDS).is_none() {
        f(&buf[..n])
    } else {
        f(&all().collect::<Vec<_>>())
    }
}

/// Calls `f` with the items of every leaf in `run`, as `with_kids` does.
fn with_items<'a, T, R>(run: Refs<'a, T>, seed: &'a T, f: impl FnOnce(&[&T]) -> R) -> R {
    let all = || {
        run.iter().flat_map(|kid| match &*kid.node {
            Node::Leaf(items) => items.iter(),
            Node::Branch(_) => [].iter(),
        })
    };
    let mut buf = [seed; ITEMS];
    let mut n = 0;
    for (slot, item) in buf.iter_mut().zip(all()) {
        *slot = item;
        n += 1;
    }
    if all().nth(ITEMS).is_none() {
        f(&buf[..n])
    } else {
        f(&all().collect::<Vec<_>>())
    }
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
            Ordering::Greater => with_kids(old, |kids| self.unify(kids, ho - 1, new, hn)),
            Ordering::Less => with_kids(new, |kids| self.unify(old, ho, kids, hn - 1)),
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

    /// One run of unmatched nodes on each side. With as many nodes on
    /// each side they are compared in pairs, which is how an edit inside
    /// a node shows; otherwise the run is expanded one level and its
    /// shared nodes are matched again.
    fn run(&mut self, old: Refs<'_, T>, new: Refs<'_, T>, h: u8, po: usize, pn: usize) {
        if old.is_empty() || new.is_empty() {
            self.emit(po..po + total(old), pn..pn + total(new));
        } else if old.len() == new.len() {
            let (mut po, mut pn) = (po, pn);
            for (a, b) in old.iter().zip(new) {
                self.pair(a, b, h, po, pn);
                po += a.len;
                pn += b.len;
            }
        } else if h == 0 {
            let seed = first_item(old);
            let others = first_item(new);
            match (seed, others) {
                (Some(seed), Some(others)) => with_items(old, seed, |a| {
                    with_items(new, others, |b| self.items(a, b, po, pn));
                }),
                _ => self.emit(po..po + total(old), pn..pn + total(new)),
            }
        } else {
            with_kids(old, |a| with_kids(new, |b| self.lists(a, b, h - 1, po, pn)));
        }
    }

    /// Two nodes of height `h` at the same place.
    fn pair(&mut self, old: &Kid<T>, new: &Kid<T>, h: u8, po: usize, pn: usize) {
        match (&*old.node, &*new.node) {
            (Node::Leaf(a), Node::Leaf(b)) => {
                let mut refs_a: [&T; MAX] = [&a[0]; MAX];
                let mut refs_b: [&T; MAX] = [&b[0]; MAX];
                for (slot, item) in refs_a.iter_mut().zip(a) {
                    *slot = item;
                }
                for (slot, item) in refs_b.iter_mut().zip(b) {
                    *slot = item;
                }
                self.items(&refs_a[..a.len()], &refs_b[..b.len()], po, pn);
            }
            (Node::Branch(a), Node::Branch(b)) => {
                let mut kids_a: [&Kid<T>; MAX] = [&a.kids[0]; MAX];
                let mut kids_b: [&Kid<T>; MAX] = [&b.kids[0]; MAX];
                for (slot, kid) in kids_a.iter_mut().zip(&a.kids) {
                    *slot = kid;
                }
                for (slot, kid) in kids_b.iter_mut().zip(&b.kids) {
                    *slot = kid;
                }
                self.lists(
                    &kids_a[..a.kids.len()],
                    &kids_b[..b.kids.len()],
                    h - 1,
                    po,
                    pn,
                );
            }
            _ => self.emit(po..po + old.len, pn..pn + new.len),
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

#[cfg(feature = "perf")]
impl<T> Tree<T> {
    /// How many nodes of `self` an older snapshot does not share: what
    /// the edits between them copied.
    pub(crate) fn unshared_nodes(&self, old: &Tree<T>) -> usize {
        fn count<T>(new: &Arc<Node<T>>, old: &Arc<Node<T>>) -> usize {
            if Arc::ptr_eq(new, old) {
                return 0;
            }
            1 + match (&**new, &**old) {
                (Node::Branch(a), Node::Branch(b)) => {
                    a.kids.len().abs_diff(b.kids.len())
                        + a.kids
                            .iter()
                            .zip(&b.kids)
                            .map(|(x, y)| count(&x.node, &y.node))
                            .sum::<usize>()
                }
                _ => 0,
            }
        }
        match (&self.root, &old.root) {
            (Some(new), Some(old)) => count(new, old),
            _ => 0,
        }
    }
}
