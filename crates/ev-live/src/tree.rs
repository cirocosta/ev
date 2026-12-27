//! A persistent sequence, the container of every row list and of the
//! directory.
//!
//! Contract: nodes of up to 32 children sit behind `Arc`s and carry a
//! count. Cloning a [`Tree`] is O(1). An edit copies only the path to the
//! edit (or mutates it in place when the path is uniquely owned), so a
//! snapshot shares every node an edit did not touch, and [`Tree::diff`]
//! skips shared subtrees by pointer.
//!
//! Invariants, checked by the model test:
//! 1. all leaves are at one depth, a leaf is never empty, and a branch
//!    has 1 to 32 kids whose counts sum to its own;
//! 2. appends fill the rightmost leaf, so an append-only tree is packed
//!    and its depth is `ceil(log32 n)`;
//! 3. depth is at most `1 + ceil(log2(n) / 4)` (`log16`), enforced after
//!    each edit. Splices may leave sparse nodes, and a tree that drifts
//!    past the bound is rebuilt packed from its items, which costs O(n)
//!    but takes many sparse-making edits to reach again.
//!
//! Every tree has an identity epoch, [`Tree::epoch`]. A tree built from
//! scratch (new, collected from items) gets a new one; clones and edits
//! keep it, and so does a repack, which rebuilds only the branches above
//! the existing leaves. Trees of different epochs share no node, so
//! `diff` between them reports one change covering everything in O(1) and
//! the consumer rebuilds instead of walking both.
//!
//! A tree can record the regions its edits changed ([`Tree::take_changes`]):
//! the same regions `diff` would find against the snapshot taken at the
//! last take, found by the editor that knows them instead of by a walk of
//! two trees. The record is bounded; past [`MAX_REGIONS`] it is dropped.
//! A tree built from scratch has no record, and clones carry none.
//!
//! Limits: `splice` collects its items first. Iterators allocate nothing.
//! `diff` allocates nothing either. A run of changed nodes with different
//! counts on its two sides that is longer than its stack buffers (more
//! than 1,024 nodes or items) is reported as one change, not walked.

use std::fmt;
use std::ops::Range;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

mod diff;
mod iter;
#[cfg(test)]
mod tests;

pub use diff::Change;
pub use iter::Iter;

/// The most children a node holds.
const MAX: usize = 32;

/// The most regions a tree's record of edits keeps before it is dropped
/// and a reader diffs instead.
pub const MAX_REGIONS: usize = 256;

/// The regions edited since the last take, relative to the tree as it was
/// then: ascending, disjoint and not touching.
#[derive(Default)]
struct Log {
    regions: Vec<Change>,
    /// More than [`MAX_REGIONS`] regions: the record is not worth keeping.
    overflow: bool,
}

impl Log {
    /// Notes that the items `a..b` of the tree as it is now are replaced
    /// by `k` items. Regions the edit touches merge into one: the edit's
    /// span, widened to take in whole regions, holds in `new` what the
    /// tree has now and in `old` what the base had there.
    fn edit(&mut self, a: usize, b: usize, k: usize) {
        if self.overflow || (a == b && k == 0) {
            return;
        }
        let regions = &mut self.regions;
        // a region's `new.end - old.end` is the shift of everything after it.
        let shift = |c: &Change| c.new.end.cast_signed() - c.old.end.cast_signed();
        let lo = regions.partition_point(|c| c.new.end < a);
        let hi = regions.partition_point(|c| c.new.start <= b);
        let before = lo.checked_sub(1).map_or(0, |at| shift(&regions[at]));
        let (start, end, after) = if lo < hi {
            (
                a.min(regions[lo].new.start),
                b.max(regions[hi - 1].new.end),
                shift(&regions[hi - 1]),
            )
        } else {
            (a, b, before)
        };
        let delta = k.cast_signed() - (b - a).cast_signed();
        let merged = Change {
            old: (start.cast_signed() - before).cast_unsigned()
                ..(end.cast_signed() - after).cast_unsigned(),
            new: start..(end.cast_signed() + delta).cast_unsigned(),
        };
        let keep = !(merged.old.is_empty() && merged.new.is_empty());
        regions.splice(lo..hi.max(lo), keep.then_some(merged));
        if delta != 0 {
            let from = lo + usize::from(keep);
            for later in &mut regions[from..] {
                later.new.start = (later.new.start.cast_signed() + delta).cast_unsigned();
                later.new.end = (later.new.end.cast_signed() + delta).cast_unsigned();
            }
        }
        if regions.len() > MAX_REGIONS {
            regions.clear();
            self.overflow = true;
        }
    }
}

enum Node<T> {
    Leaf(Vec<T>),
    Branch(Branch<T>),
}

struct Branch<T> {
    /// Leaves are height 0.
    height: u8,
    len: usize,
    kids: Vec<Kid<T>>,
}

/// A child with its item count, kept beside the pointer so a descent does
/// not touch the child to know where to go.
struct Kid<T> {
    len: usize,
    node: Arc<Node<T>>,
}

impl<T> Clone for Kid<T> {
    fn clone(&self) -> Self {
        Self {
            len: self.len,
            node: Arc::clone(&self.node),
        }
    }
}

impl<T: Clone> Clone for Node<T> {
    fn clone(&self) -> Self {
        match self {
            Self::Leaf(items) => Self::Leaf(items.clone()),
            Self::Branch(b) => Self::Branch(Branch {
                height: b.height,
                len: b.len,
                kids: b.kids.clone(),
            }),
        }
    }
}

/// `node`, unshared, for an edit that adds up to `items` to a leaf or
/// `kids` to a branch: a shared node is copied with room for them, so the
/// edit does not allocate again right after the copy. An edit that only
/// replaces (`set_node`) keeps `Arc::make_mut`'s exact copy.
fn unshared_for<T: Clone>(node: &mut Arc<Node<T>>, items: usize, kids: usize) -> &mut Node<T> {
    fn with_room<E: Clone>(from: &[E], extra: usize) -> Vec<E> {
        let mut copy = Vec::with_capacity(from.len() + extra);
        copy.extend_from_slice(from);
        copy
    }
    if Arc::get_mut(node).is_none() {
        let copy = match &**node {
            Node::Leaf(have) => Node::Leaf(with_room(have, items)),
            Node::Branch(b) => Node::Branch(Branch {
                height: b.height,
                len: b.len,
                kids: with_room(&b.kids, kids),
            }),
        };
        *node = Arc::new(copy);
    }
    Arc::get_mut(node).expect("the node was just made unshared")
}

impl<T> Node<T> {
    fn len(&self) -> usize {
        match self {
            Self::Leaf(items) => items.len(),
            Self::Branch(b) => b.len,
        }
    }

    fn height(&self) -> u8 {
        match self {
            Self::Leaf(_) => 0,
            Self::Branch(b) => b.height,
        }
    }
}

fn kid<T>(node: Arc<Node<T>>) -> Kid<T> {
    Kid {
        len: node.len(),
        node,
    }
}

/// The kid that holds `index` and the index inside it.
fn locate<T>(kids: &[Kid<T>], mut index: usize) -> Option<(usize, usize)> {
    for (at, kid) in kids.iter().enumerate() {
        if index < kid.len {
            return Some((at, index));
        }
        index -= kid.len;
    }
    None
}

/// A persistent sequence: nodes of up to 32 children behind `Arc`s, each
/// with a count. Cloning is O(1); an edit copies only the path to the
/// edit; snapshots share every untouched node.
pub struct Tree<T> {
    root: Option<Arc<Node<T>>>,
    len: usize,
    epoch: u64,
    /// What edits changed since the last take; `None` when not recording.
    log: Option<Log>,
}

/// Hands out identities to trees built from scratch.
fn next_epoch() -> u64 {
    static EPOCHS: AtomicU64 = AtomicU64::new(1);
    EPOCHS.fetch_add(1, Ordering::Relaxed)
}

impl<T> Clone for Tree<T> {
    fn clone(&self) -> Self {
        Self {
            root: self.root.clone(),
            len: self.len,
            epoch: self.epoch,
            log: None,
        }
    }
}

impl<T> Default for Tree<T> {
    fn default() -> Self {
        Self {
            root: None,
            len: 0,
            epoch: next_epoch(),
            log: None,
        }
    }
}

impl<T: fmt::Debug> fmt::Debug for Tree<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl<'a, T> IntoIterator for &'a Tree<T> {
    type Item = &'a T;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<T: Clone> FromIterator<T> for Tree<T> {
    fn from_iter<I: IntoIterator<Item = T>>(items: I) -> Self {
        Self::from_vec(items.into_iter().collect())
    }
}

impl<T> Tree<T> {
    /// The identity of the build this tree descends from. It changes when
    /// a tree is built from scratch and stays through clones, edits, and
    /// repacks. `diff` between trees of different epochs is O(1) and says
    /// everything changed.
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    /// Moves into `out` (replacing what it held) the regions edits changed
    /// since the last call, in the terms of [`Tree::diff`] against the tree
    /// as it was then: apply each region's `new` range, in order, over the
    /// older tree's `old` range to get this tree. It returns whether that
    /// record is good. It is not for the first call, which starts the
    /// record, nor when this tree was built from scratch (a record lives
    /// and dies with its tree; clones have none) or edited in more than
    /// [`MAX_REGIONS`] regions: `out` is then empty and a diff is needed.
    /// Recording goes on after the call. It allocates only to grow `out`
    /// and the record.
    pub fn take_changes(&mut self, out: &mut Vec<Change>) -> bool {
        out.clear();
        if let Some(log) = &mut self.log {
            let good = !log.overflow;
            out.extend_from_slice(&log.regions);
            log.regions.clear();
            log.overflow = false;
            good
        } else {
            self.log = Some(Log::default());
            false
        }
    }

    /// The number of items.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether the tree holds no item.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Whether `other` is this very tree: the same root node, or both
    /// empty. Cheap, and it never reads an item.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        match (&self.root, &other.root) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    /// The levels from the root to the leaves, zero for an empty tree.
    pub fn depth(&self) -> usize {
        self.root
            .as_ref()
            .map_or(0, |r| usize::from(r.height()) + 1)
    }

    /// The item at `index`, in O(log n).
    pub fn get(&self, index: usize) -> Option<&T> {
        let mut index = index;
        let mut node: &Node<T> = self.root.as_deref()?;
        loop {
            match node {
                Node::Leaf(items) => return items.get(index),
                Node::Branch(b) => {
                    let (at, rest) = locate(&b.kids, index)?;
                    node = &b.kids[at].node;
                    index = rest;
                }
            }
        }
    }

    /// The item and its successor. Adjacent items in one leaf share a descent.
    pub fn get_with_next(&self, index: usize) -> Option<(&T, Option<&T>)> {
        let mut offset = index;
        let mut node = self.root.as_deref()?;
        loop {
            match node {
                Node::Leaf(items) => {
                    let row = items.get(offset)?;
                    let next = items.get(offset + 1).or_else(|| self.get(index + 1));
                    return Some((row, next));
                }
                Node::Branch(b) => {
                    let (at, rest) = locate(&b.kids, offset)?;
                    node = &b.kids[at].node;
                    offset = rest;
                }
            }
        }
    }

    /// The containing leaf up to and including `index`, or `None` out of bounds.
    /// Use this to scan backward without a root descent per item.
    pub fn leaf_prefix(&self, mut index: usize) -> Option<&[T]> {
        let mut node: &Node<T> = self.root.as_deref()?;
        loop {
            match node {
                Node::Leaf(items) => return items.get(..=index),
                Node::Branch(b) => {
                    let (at, rest) = locate(&b.kids, index)?;
                    node = &b.kids[at].node;
                    index = rest;
                }
            }
        }
    }

    /// The number of leading items for which `pred` holds, in
    /// O(log n) probes, where `pred` holds for a prefix of the items and
    /// fails after it (as [`slice::partition_point`]).
    pub fn partition_point(&self, mut pred: impl FnMut(&T) -> bool) -> usize {
        match self.root.as_deref() {
            Some(root) => partition_node(root, &mut pred),
            None => 0,
        }
    }

    /// The items in order. It allocates nothing.
    pub fn iter(&self) -> Iter<'_, T> {
        self.range(0..self.len)
    }

    /// The items in `range` in O(log n + k), allocating nothing. The
    /// range is clamped to the tree.
    pub fn range(&self, range: Range<usize>) -> Iter<'_, T> {
        Iter::new(self, range)
    }
}

impl<T: Clone> Tree<T> {
    /// Puts into `out` (replacing what it held) the regions that turn
    /// `old` into `self`: `recorded` when the caller has them from
    /// [`Tree::take_changes`] and trusts them to be relative to `old`,
    /// otherwise a [`Tree::diff`]. Recorded regions are copied, so `out`
    /// with room allocates nothing.
    pub(crate) fn changes_from(
        &self,
        old: &Tree<T>,
        recorded: Option<&[Change]>,
        same: impl Fn(&T, &T) -> bool,
        out: &mut Vec<Change>,
    ) {
        out.clear();
        match recorded {
            Some(regions) => out.extend_from_slice(regions),
            None => self.diff(old, same, |change| out.push(change)),
        }
    }

    /// An empty tree.
    pub fn new() -> Self {
        Self::default()
    }

    /// A packed tree of `items`.
    fn from_vec(items: Vec<T>) -> Self {
        let len = items.len();
        let mut leaves = Vec::new();
        chunk_even(items, true, &mut leaves, |chunk| {
            Arc::new(Node::Leaf(chunk))
        });
        Self {
            root: build_root(leaves),
            len,
            epoch: next_epoch(),
            log: None,
        }
    }

    /// Appends `item`, in amortized O(log n). A uniquely owned path is
    /// mutated in place; a shared one is copied.
    pub fn push(&mut self, item: T) {
        self.note(self.len, self.len, 1);
        self.push_unrecorded(item);
    }

    fn note(&mut self, a: usize, b: usize, k: usize) {
        if let Some(log) = &mut self.log {
            log.edit(a, b, k);
        }
    }

    fn push_unrecorded(&mut self, item: T) {
        match &mut self.root {
            None => self.root = Some(Arc::new(Node::Leaf(vec![item]))),
            Some(root) => {
                if let Some(sibling) = push_node(root, item) {
                    let height = root.height() + 1;
                    let first = kid(Arc::clone(root));
                    *root = Arc::new(Node::Branch(Branch {
                        height,
                        len: first.len + sibling.len(),
                        kids: vec![first, kid(sibling)],
                    }));
                }
            }
        }
        self.len += 1;
    }

    /// Replaces the item at `index`.
    ///
    /// # Panics
    /// When `index` is out of range, as a slice index does.
    pub fn set(&mut self, index: usize, item: T) {
        assert!(
            index < self.len,
            "set index {index} out of range {}",
            self.len
        );
        self.note(index, index + 1, 1);
        if let Some(root) = &mut self.root {
            set_node(root, index, item);
        }
    }

    /// Replaces `range` with `items`, which may be any number of items.
    ///
    /// # Panics
    /// When `range` is reversed or ends past the tree.
    pub fn splice(&mut self, range: Range<usize>, items: impl IntoIterator<Item = T>) {
        assert!(
            range.start <= range.end && range.end <= self.len,
            "splice range {range:?} out of range {}",
            self.len
        );
        let mut items: Vec<T> = items.into_iter().collect();
        if range.is_empty() && items.is_empty() {
            return;
        }
        self.note(range.start, range.end, items.len());
        if range.start == self.len {
            for item in items {
                self.push_unrecorded(item);
            }
            return;
        }
        // an edit inside one leaf, which stays between 1 and 32 items,
        // changes that leaf and the counts above it and nothing else.
        if let Some(root) = &mut self.root
            && fits_in_leaf(root, range.start, range.end, items.len())
        {
            let added = items.len();
            splice_in_leaf(root, range.start, range.end, &mut items);
            self.len = self.len - range.len() + added;
            return;
        }
        let new_len = self.len - range.len() + items.len();
        let mut out = Vec::new();
        if let Some(root) = self.root.take() {
            splice_node(&root, range.start, range.end, &mut items, &mut out);
        }
        self.root = build_root(out);
        self.len = new_len;
        self.keep_shallow();
    }

    /// Drops the items from `len` on.
    pub fn truncate(&mut self, len: usize) {
        if len < self.len {
            self.splice(len..self.len, std::iter::empty());
        }
    }

    /// Repacks a tree whose depth passed the bound (invariant 3): the
    /// branches are built again over the leaves it has, which stay as
    /// they are. The epoch does not change and a diff against an older
    /// snapshot still finds the shared leaves. The cost is the number of
    /// leaves, not of items. The depth over `n` leaves is
    /// `1 + ceil(log32 n)`, within the bound for any leaf sizes.
    fn keep_shallow(&mut self) {
        if self.depth() > depth_bound(self.len) {
            let mut leaves = Vec::new();
            if let Some(root) = &self.root {
                collect_leaves(root, &mut leaves);
            }
            self.root = build_root(leaves);
            #[cfg(test)]
            tests::REPACKS.with(|n| n.set(n.get() + 1));
        }
    }
}

/// The last item under `node`; a leaf is never empty.
fn last_item<T>(mut node: &Node<T>) -> Option<&T> {
    loop {
        match node {
            Node::Leaf(items) => return items.last(),
            Node::Branch(b) => node = &b.kids.last()?.node,
        }
    }
}

/// [`Tree::partition_point`] under `node`.
fn partition_node<T>(node: &Node<T>, pred: &mut impl FnMut(&T) -> bool) -> usize {
    match node {
        Node::Leaf(items) => items.partition_point(pred),
        Node::Branch(b) => {
            // the first kid whose last item fails.
            let (mut low, mut high) = (0, b.kids.len());
            while low < high {
                let mid = low + (high - low) / 2;
                if last_item(&b.kids[mid].node).is_some_and(&mut *pred) {
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            let before: usize = b.kids[..low].iter().map(|kid| kid.len).sum();
            match b.kids.get(low) {
                Some(kid) => before + partition_node(&kid.node, pred),
                None => before,
            }
        }
    }
}

/// Whether `lo..hi` lies inside one leaf of `node` and that leaf, with
/// `add` items in place of the range, keeps between 1 and [`MAX`] items.
fn fits_in_leaf<T>(node: &Node<T>, lo: usize, hi: usize, add: usize) -> bool {
    match node {
        Node::Leaf(items) => {
            let next = items.len() - (hi - lo) + add;
            (1..=MAX).contains(&next)
        }
        Node::Branch(b) => {
            // the kid the range starts in; an insertion at a boundary
            // goes into the kid before it.
            let mut start = 0;
            for kid in &b.kids {
                let end = start + kid.len;
                let inside = if lo == hi { end >= lo } else { end > lo };
                if inside {
                    return hi <= end && fits_in_leaf(&kid.node, lo - start, hi - start, add);
                }
                start = end;
            }
            false
        }
    }
}

/// Makes the edit [`fits_in_leaf`] approved: the path to the leaf is
/// copied where it is shared and edited in place where it is not.
fn splice_in_leaf<T: Clone>(node: &mut Arc<Node<T>>, lo: usize, hi: usize, ins: &mut Vec<T>) {
    // the leaf may grow; the branches on the way keep their kids
    match unshared_for(node, ins.len().saturating_sub(hi - lo), 0) {
        Node::Leaf(items) => {
            items.splice(lo..hi, ins.drain(..));
        }
        Node::Branch(b) => {
            let mut start = 0;
            let mut found = None;
            for (at, kid) in b.kids.iter().enumerate() {
                let end = start + kid.len;
                let inside = if lo == hi { end >= lo } else { end > lo };
                if inside {
                    found = Some((at, start));
                    break;
                }
                start = end;
            }
            let Some((at, start)) = found else { return };
            let before = b.kids[at].node.len();
            splice_in_leaf(&mut b.kids[at].node, lo - start, hi - start, ins);
            let after = b.kids[at].node.len();
            b.kids[at].len = after;
            b.len = b.len - before + after;
        }
    }
}

/// Pushes the leaves under `node`, in order.
fn collect_leaves<T>(node: &Arc<Node<T>>, out: &mut Vec<Arc<Node<T>>>) {
    match &**node {
        Node::Leaf(_) => out.push(Arc::clone(node)),
        Node::Branch(b) => {
            for kid in &b.kids {
                collect_leaves(&kid.node, out);
            }
        }
    }
}

/// The depth invariant 3 allows for `len` items.
fn depth_bound(len: usize) -> usize {
    // ceil(log2 len), then log16 as a quarter of it.
    let bits = len.saturating_sub(1).bit_width() as usize;
    1 + bits.div_ceil(4)
}

/// Appends to the rightmost path. A full node stays as it is and the
/// returned sibling, a one-item chain, continues after it.
fn push_node<T: Clone>(node: &mut Arc<Node<T>>, item: T) -> Option<Arc<Node<T>>> {
    // a leaf takes the item, a branch may take a sibling of its last kid
    match unshared_for(node, 1, 1) {
        Node::Leaf(items) => {
            if items.len() < MAX {
                items.push(item);
                None
            } else {
                // room for the leaf to fill without growing its vector.
                let mut next = Vec::with_capacity(MAX);
                next.push(item);
                Some(Arc::new(Node::Leaf(next)))
            }
        }
        Node::Branch(b) => {
            let last = b.kids.last_mut()?;
            match push_node(&mut last.node, item) {
                None => {
                    last.len += 1;
                    b.len += 1;
                    None
                }
                Some(sibling) => {
                    if b.kids.len() < MAX {
                        b.len += sibling.len();
                        b.kids.push(kid(sibling));
                        None
                    } else {
                        let mut kids = Vec::with_capacity(MAX);
                        kids.push(kid(sibling));
                        Some(Arc::new(Node::Branch(Branch {
                            height: b.height,
                            len: kids[0].len,
                            kids,
                        })))
                    }
                }
            }
        }
    }
}

fn set_node<T: Clone>(node: &mut Arc<Node<T>>, index: usize, item: T) {
    match Arc::make_mut(node) {
        Node::Leaf(items) => {
            if let Some(slot) = items.get_mut(index) {
                *slot = item;
            }
        }
        Node::Branch(b) => {
            if let Some((at, rest)) = locate(&b.kids, index) {
                set_node(&mut b.kids[at].node, rest, item);
            }
        }
    }
}

/// Splits `items` into nodes of at most `MAX`: full nodes with a short
/// last one when `fill_left` (an append keeps the left packed), else of
/// even sizes.
fn chunk_even<I, N>(items: Vec<I>, fill_left: bool, out: &mut Vec<N>, make: impl Fn(Vec<I>) -> N) {
    let total = items.len();
    if total == 0 {
        return;
    }
    let pieces = total.div_ceil(MAX);
    let mut rest = items.into_iter();
    for piece in 0..pieces {
        let size = if fill_left {
            MAX.min(total - piece * MAX)
        } else {
            total / pieces + usize::from(piece < total % pieces)
        };
        out.push(make(rest.by_ref().take(size).collect()));
    }
}

/// Replaces local `lo..hi` of `node` with `ins` (consumed by the leaf
/// that holds `lo`) and pushes the nodes that take its place, all at its
/// height, onto `out`: none when the node vanishes, several when it grew
/// past `MAX`.
fn splice_node<T: Clone>(
    node: &Arc<Node<T>>,
    lo: usize,
    hi: usize,
    ins: &mut Vec<T>,
    out: &mut Vec<Arc<Node<T>>>,
) {
    match &**node {
        Node::Leaf(items) => {
            let mut next = Vec::with_capacity(items.len() - (hi - lo) + ins.len());
            next.extend_from_slice(&items[..lo]);
            next.append(ins);
            next.extend_from_slice(&items[hi..]);
            chunk_even(next, lo == items.len(), out, |c| Arc::new(Node::Leaf(c)));
        }
        Node::Branch(b) => {
            let empty = lo == hi;
            // first kid the range or the insertion point falls in.
            let (mut first, mut first_start, mut start) = (b.kids.len(), 0, 0);
            for (at, kid) in b.kids.iter().enumerate() {
                let end = start + kid.len;
                if if empty { end >= lo } else { end > lo } {
                    (first, first_start) = (at, start);
                    break;
                }
                start = end;
            }
            debug_assert!(first < b.kids.len(), "splice start inside the node");
            let (mut last, mut last_start) = (first, first_start);
            if !empty {
                let mut start = first_start;
                for (at, kid) in b.kids.iter().enumerate().skip(first) {
                    if start >= hi {
                        break;
                    }
                    (last, last_start) = (at, start);
                    start += kid.len;
                }
            }
            let mut mid = Vec::new();
            if first == last {
                splice_node(
                    &b.kids[first].node,
                    lo - first_start,
                    hi - first_start,
                    ins,
                    &mut mid,
                );
            } else {
                splice_node(
                    &b.kids[first].node,
                    lo - first_start,
                    b.kids[first].len,
                    ins,
                    &mut mid,
                );
                splice_node(
                    &b.kids[last].node,
                    0,
                    hi - last_start,
                    &mut Vec::new(),
                    &mut mid,
                );
            }
            let mut kids = Vec::with_capacity(b.kids.len() + mid.len());
            kids.extend_from_slice(&b.kids[..first]);
            kids.extend(mid.into_iter().map(kid));
            kids.extend_from_slice(&b.kids[last + 1..]);
            let height = b.height;
            chunk_even(kids, lo == b.len, out, |kids| {
                Arc::new(Node::Branch(Branch {
                    height,
                    len: kids.iter().map(|k| k.len).sum(),
                    kids,
                }))
            });
        }
    }
}

/// Joins same-height nodes under new branches until one root remains,
/// then drops branches that have a single kid.
fn build_root<T>(mut level: Vec<Arc<Node<T>>>) -> Option<Arc<Node<T>>> {
    while level.len() > 1 {
        let height = level[0].height() + 1;
        let mut upper = Vec::with_capacity(level.len().div_ceil(MAX));
        let kids: Vec<Kid<T>> = level.into_iter().map(kid).collect();
        chunk_even(kids, true, &mut upper, |kids| {
            Arc::new(Node::Branch(Branch {
                height,
                len: kids.iter().map(|k| k.len).sum(),
                kids,
            }))
        });
        level = upper;
    }
    let mut root = level.pop()?;
    while let Node::Branch(b) = &*root
        && b.kids.len() == 1
    {
        let only = Arc::clone(&b.kids[0].node);
        root = only;
    }
    Some(root)
}
