//! Which listed conversations started which, as the sidebar nests them:
//! a subagent under the session that delegated it, and a fork under
//! the conversation it came from. Provenance only shapes
//! the list; archive and delete follow subagent ownership alone.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use ev_client::SessionInfo;
use rustc_hash::{FxHashMap, FxHasher};

use super::Key;
use super::listing::{Entry, archived};
use crate::attention::{self, Mark, Seen};

/// The deepest indentation; deeper conversations share it.
pub(super) const DEPTH: u8 = 3;

/// How far each level of a branch sits in, as in the files tree.
pub(super) const STEP: f32 = 14.;

/// The conversation `s` came from: the session that delegated it, or
/// else the one it forked from.
pub(super) fn origin(s: &SessionInfo) -> Option<&str> {
    s.parent
        .as_ref()
        .map(|p| p.session.as_str())
        .or_else(|| s.fork.as_ref().map(|f| f.session.as_str()))
}

/// The conversations `all` shows at its top level, in its order: every
/// one when `forest` is `None`.
pub(super) fn top_level<'a>(forest: Option<&Forest<'a>>, all: &[Entry<'a>]) -> Vec<Entry<'a>> {
    match forest {
        Some(forest) => forest.roots().collect(),
        None => all.to_vec(),
    }
}

/// The forests the sidebar keeps between its frames, one per listing
/// scope: the trees while the listings keep them, the marks while the
/// listing and the seen record stay the same.
#[derive(Default)]
pub(super) struct Cache(Vec<Kept>);

struct Kept {
    /// the filtered feed, or the full listing when absent.
    scope: Option<String>,
    /// The change of the listing `places` were taken at.
    listing: u64,
    places: Rc<Places>,
    shape: Rc<Shape>,
    /// The marks over `shape`, and the change of the seen record they
    /// were made at.
    seen: u64,
    marks: Rc<Marks>,
}

impl Cache {
    /// Forgets every forest.
    #[cfg(test)]
    pub(super) fn clear(&mut self) {
        self.0.clear();
    }

    /// The forest of `entries`, the scope named `scope` at change
    /// `listing` of the listing: the one kept when it still applies, or
    /// else a new one, kept.
    pub(super) fn forest<'a>(
        &mut self,
        scope: Option<&str>,
        entries: &'a [Entry<'a>],
        seen: &Seen,
        listing: u64,
    ) -> Option<Forest<'a>> {
        let kept = self.0.iter().position(|k| k.scope.as_deref() == scope);
        if let Some(k) = kept.map(|i| &mut self.0[i]) {
            // a listing's addresses name its sessions only while it
            // stands: a later one may reuse them.
            let placed = k.listing == listing && k.places.fits(entries);
            if placed || k.shape.fits(entries) {
                if !placed {
                    // the same trees, of sessions that moved.
                    k.listing = listing;
                    Places::refresh(&mut k.places, entries);
                }
                // marking a session seen moves the marks, not the trees,
                // and so may a session that moved.
                if !placed || k.seen != seen.generation() {
                    k.marks = Rc::new(Marks::new(entries, &k.shape, seen));
                    k.seen = seen.generation();
                }
                return Some(Forest::of(
                    entries,
                    k.places.clone(),
                    k.shape.clone(),
                    k.marks.clone(),
                ));
            }
        }
        let Some(shape) = Shape::new(entries).map(Rc::new) else {
            if let Some(i) = kept {
                self.0.swap_remove(i);
            }
            return None;
        };
        let places = if let Some(i) = kept {
            Places::refresh(&mut self.0[i].places, entries);
            self.0[i].places.clone()
        } else {
            Rc::new(Places::new(entries))
        };
        let marks = Rc::new(Marks::new(entries, &shape, seen));
        let k = Kept {
            scope: scope.map(str::to_string),
            listing,
            places: places.clone(),
            shape: shape.clone(),
            seen: seen.generation(),
            marks: marks.clone(),
        };
        match kept {
            Some(i) => self.0[i] = k,
            None => self.0.push(k),
        }
        Some(Forest::of(entries, places, shape, marks))
    }
}

/// The conversations of one listing scope as trees, by their index in
/// it. Every conversation is in exactly one tree. An archived fork
/// starts its own tree, so it shows with the archived ones rather
/// than inline under a live origin.
pub(super) struct Forest<'a> {
    entries: &'a [Entry<'a>],
    places: Rc<Places>,
    shape: Rc<Shape>,
    marks: Rc<Marks>,
    /// The unfolded branches, sorted.
    open: Vec<usize>,
}

/// Where a scope's conversations are listed, by machine and address.
#[derive(Default)]
struct Places {
    /// The scope's conversations, to tell a listing still applies.
    scope: Vec<(String, usize)>,
    at: FxHashMap<String, FxHashMap<usize, usize>>,
}

impl Places {
    fn new(entries: &[Entry]) -> Self {
        let mut places = Self::default();
        places.refill(entries);
        places
    }

    fn refresh(cached: &mut Rc<Self>, entries: &[Entry]) {
        if let Some(places) = Rc::get_mut(cached) {
            places.refill(entries);
        } else {
            // a retained forest must keep its original address-to-index map.
            *cached = Rc::new(Self::new(entries));
        }
    }

    fn refill(&mut self, entries: &[Entry]) {
        self.scope.resize_with(entries.len(), Default::default);
        for locations in self.at.values_mut() {
            locations.clear();
        }
        for (i, ((name, at), &(machine, session))) in self.scope.iter_mut().zip(entries).enumerate()
        {
            machine.clone_into(name);
            *at = address(session);
            if let Some(locations) = self.at.get_mut(machine) {
                locations.insert(*at, i);
            } else {
                let mut locations = FxHashMap::default();
                locations.insert(*at, i);
                self.at.insert(machine.to_owned(), locations);
            }
        }
        self.at.retain(|_, locations| !locations.is_empty());
    }

    /// Whether these are where `entries` are listed now.
    fn fits(&self, entries: &[Entry]) -> bool {
        self.scope.len() == entries.len()
            && self
                .scope
                .iter()
                .zip(entries)
                .all(|((machine, a), (m, s))| machine == m && *a == address(s))
    }
}

/// What a forest knows of its scope, owned so that it can be kept.
pub(super) struct Shape {
    /// What each conversation gave the trees, to tell they still apply.
    traits: Vec<u64>,
    /// The first conversation by machine and id.
    keys: FxHashMap<u64, usize>,
    parent: Vec<Option<usize>>,
    /// The children of `i` are `kids[first[i]..first[i + 1]]`, in
    /// listing order.
    first: Vec<usize>,
    kids: Vec<usize>,
    roots: Vec<usize>,
    /// Archived, or delegated by a conversation that is.
    gone: Vec<bool>,
    descendants: Vec<usize>,
    /// Every conversation after its parent.
    order: Vec<usize>,
}

/// What the conversations of a [`Shape`] need from the reader, which
/// moves as the seen record does while the trees stand.
pub(super) struct Marks {
    /// Each conversation's own mark.
    own: Vec<Mark>,
    /// The most pressing mark among each conversation's descendants.
    hidden: Vec<Mark>,
}

impl Marks {
    fn new(entries: &[Entry], shape: &Shape, seen: &Seen) -> Self {
        let marks: Vec<Mark> = entries
            .iter()
            .map(|&(m, s)| attention::mark(m, s, Some(seen)))
            .collect();
        let mut hidden = vec![Mark::Quiet; marks.len()];
        for &i in shape.order.iter().rev() {
            if let Some(p) = shape.parent[i] {
                // marks order most pressing first.
                hidden[p] = hidden[p].min(hidden[i]).min(marks[i]);
            }
        }
        Self { own: marks, hidden }
    }
}

/// A conversation as a branch shows it.
pub(super) struct Node<'a> {
    pub(super) entry: Entry<'a>,
    /// Its own mark.
    pub(super) mark: Mark,
    /// Its level in the branch, at most [`DEPTH`].
    pub(super) depth: u8,
    pub(super) descendants: usize,
    pub(super) open: bool,
    /// What a folded branch hides; quiet while it is open.
    pub(super) hidden: Mark,
    /// Delegated by an archived conversation, and so archived with it.
    pub(super) origin_gone: bool,
}

fn address(s: &SessionInfo) -> usize {
    std::ptr::from_ref(s) as usize
}

fn key_hash(machine: &str, id: &str) -> u64 {
    let mut hasher = FxHasher::default();
    (machine, id).hash(&mut hasher);
    hasher.finish()
}

/// What the trees take from a conversation keyed `key`: its origin and
/// whether it is archived or delegated, as well as its key.
fn traits(key: u64, s: &SessionInfo) -> u64 {
    let mut hasher = FxHasher::default();
    (key, origin(s), archived(s), s.parent.is_some()).hash(&mut hasher);
    hasher.finish()
}

impl Shape {
    /// The trees of `entries`, or `None` when none came from another.
    fn new(entries: &[Entry]) -> Option<Self> {
        if entries.iter().all(|(_, s)| origin(s).is_none()) {
            return None;
        }
        let n = entries.len();
        let mut traits_of = Vec::with_capacity(n);
        let mut keys = FxHashMap::default();
        keys.reserve(n);
        for (i, &(machine, s)) in entries.iter().enumerate() {
            let key = key_hash(machine, &s.id);
            traits_of.push(traits(key, s));
            // a repeated listing keeps the first; `find` tells them apart.
            keys.entry(key).or_insert(i);
        }
        let index = |machine: &str, id: &str| {
            let &i = keys.get(&key_hash(machine, id))?;
            let (m, s) = entries[i];
            (m == machine && s.id == id).then_some(i)
        };
        // ids are random: an id listed once names its conversation even
        // when a link names its machine differently, or not at all. most
        // links resolve on their own machine, so this waits for one that
        // does not.
        let mut by_id: Option<FxHashMap<&str, Option<usize>>> = None;
        let mut parent: Vec<Option<usize>> = Vec::with_capacity(n);
        for &(machine, s) in entries {
            parent.push(origin(s).and_then(|id| {
                index(machine, id).or_else(|| {
                    let by_id = by_id.get_or_insert_with(|| unique_ids(entries));
                    by_id.get(id).copied().flatten()
                })
            }));
        }
        cut_cycles(entries, &mut parent);
        let order = parents_first(&parent);
        let mut gone = vec![false; n];
        for &i in &order {
            let s = entries[i].1;
            let delegated = s.parent.is_some();
            let source_gone = parent[i].is_some_and(|p| gone[p]);
            // independent work stays reachable when its origin is archived,
            // and archived independent work stays with the archived.
            if !delegated && (source_gone || archived(s)) {
                parent[i] = None;
            }
            gone[i] = archived(s) || (delegated && source_gone);
        }
        // count each origin's children, then place them back to front, so
        // each range keeps listing order and `first` ends at its starts.
        let mut first = vec![0; n + 1];
        for &p in parent.iter().flatten() {
            first[p] += 1;
        }
        for i in 1..=n {
            first[i] += first[i - 1];
        }
        let mut kids = vec![0; first[n]];
        for (i, p) in parent.iter().enumerate().rev() {
            if let Some(p) = *p {
                first[p] -= 1;
                kids[first[p]] = i;
            }
        }
        let roots = (0..n).filter(|&i| parent[i].is_none()).collect();
        let mut descendants = vec![0; n];
        for &i in order.iter().rev() {
            if let Some(p) = parent[i] {
                descendants[p] += descendants[i] + 1;
            }
        }
        Some(Self {
            traits: traits_of,
            keys,
            parent,
            first,
            kids,
            roots,
            gone,
            descendants,
            order,
        })
    }

    /// Whether these are the trees of `entries`: each listed where it
    /// was, giving them what it did.
    fn fits(&self, entries: &[Entry]) -> bool {
        self.traits.len() == entries.len()
            && self
                .traits
                .iter()
                .zip(entries)
                .all(|(&t, &(machine, s))| t == traits(key_hash(machine, &s.id), s))
    }
}

impl<'a> Forest<'a> {
    /// The trees of `entries`, or `None` when none came from another.
    pub(super) fn new(entries: &'a [Entry<'a>], seen: &Seen) -> Option<Self> {
        let shape = Shape::new(entries)?;
        let marks = Marks::new(entries, &shape, seen);
        let places = Places::new(entries);
        Some(Self::of(
            entries,
            Rc::new(places),
            Rc::new(shape),
            Rc::new(marks),
        ))
    }

    /// The trees of `entries` as `shape`, made from them or from a
    /// listing that gave the same, with `places` and `marks` over it.
    fn of(
        entries: &'a [Entry<'a>],
        places: Rc<Places>,
        shape: Rc<Shape>,
        marks: Rc<Marks>,
    ) -> Self {
        Self {
            entries,
            places,
            shape,
            marks,
            open: Vec::new(),
        }
    }

    /// Unfolds the branches the reader unfolded, by one lookup each.
    pub(super) fn unfold(&mut self, unfolded: &HashSet<Key>) {
        self.open = unfolded
            .iter()
            .filter_map(|(machine, id)| {
                let &i = self.shape.keys.get(&key_hash(machine, id))?;
                let (m, s) = self.entries[i];
                (m == machine && s.id == *id).then_some(i)
            })
            .collect();
        self.open.sort_unstable();
    }

    /// Where `entry` is, by identity: a repeated listing of a key is not
    /// its first.
    pub(super) fn find(&self, (machine, s): Entry) -> Option<usize> {
        self.places.at.get(machine)?.get(&address(s)).copied()
    }

    /// The conversations that start a tree, in listing order.
    pub(super) fn roots(&self) -> impl Iterator<Item = Entry<'a>> + '_ {
        self.shape.roots.iter().map(|&i| self.entries[i])
    }

    /// The conversations that `i` came from, nearest first.
    pub(super) fn ancestors(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.shape.parent[i], |&p| self.shape.parent[p])
    }

    /// Whether this conversation is archived with its delegated ancestry.
    pub(super) fn gone(&self, i: usize) -> bool {
        self.shape.gone[i]
    }

    /// The root of `i`'s tree, and whether it is archived.
    pub(super) fn top(&self, i: usize) -> (Entry<'a>, bool) {
        let top = self.ancestors(i).last().unwrap_or(i);
        (self.entries[top], self.shape.gone[top])
    }

    /// Visits the tree at `root` depth first, into the unfolded branches.
    pub(super) fn walk(&self, root: usize, mut visit: impl FnMut(Node<'a>)) {
        // a leaf, the common case, takes no stack.
        let mut stack = Vec::new();
        let mut next = Some((root, 0usize));
        while let Some((i, depth)) = next.take().or_else(|| stack.pop()) {
            let entry = self.entries[i];
            let kids = &self.shape.kids[self.shape.first[i]..self.shape.first[i + 1]];
            let open = !kids.is_empty() && self.open.binary_search(&i).is_ok();
            visit(Node {
                entry,
                mark: self.marks.own[i],
                depth: u8::try_from(depth).unwrap_or(u8::MAX).min(DEPTH),
                descendants: self.shape.descendants[i],
                open,
                hidden: if open {
                    Mark::Quiet
                } else {
                    self.marks.hidden[i]
                },
                origin_gone: self.shape.gone[i] && !archived(entry.1),
            });
            if open {
                stack.extend(kids.iter().rev().map(|&k| (k, depth + 1)));
            }
        }
    }
}

/// Where each id is listed, or `None` for one listed more than once.
fn unique_ids<'a>(entries: &[Entry<'a>]) -> FxHashMap<&'a str, Option<usize>> {
    let mut by_id: FxHashMap<&str, Option<usize>> = FxHashMap::default();
    by_id.reserve(entries.len());
    for (i, (_, s)) in entries.iter().enumerate() {
        by_id
            .entry(s.id.as_str())
            .and_modify(|only| *only = None)
            .or_insert(Some(i));
    }
    by_id
}

/// Cuts each cycle of origins at its least machine and id, so where it
/// breaks does not depend on the listing's order.
fn cut_cycles(entries: &[Entry], parent: &mut [Option<usize>]) {
    #[derive(Clone, Copy, PartialEq)]
    enum Visit {
        New,
        Open,
        Done,
    }
    let mut visit = vec![Visit::New; parent.len()];
    let mut path = Vec::new();
    for start in 0..parent.len() {
        let mut at = Some(start);
        while let Some(i) = at {
            match visit[i] {
                Visit::Done => break,
                Visit::Open => {
                    // the walk came back to `i`: its path from `i` is a cycle.
                    let cut = path
                        .iter()
                        .copied()
                        .skip_while(|&p| p != i)
                        .min_by_key(|&p: &usize| (entries[p].0, entries[p].1.id.as_str()));
                    if let Some(cut) = cut {
                        parent[cut] = None;
                    }
                    break;
                }
                Visit::New => {
                    visit[i] = Visit::Open;
                    path.push(i);
                    at = parent[i];
                }
            }
        }
        for i in path.drain(..) {
            visit[i] = Visit::Done;
        }
    }
}

/// Every index after its parent's; `parent` has no cycles.
fn parents_first(parent: &[Option<usize>]) -> Vec<usize> {
    let mut placed = vec![false; parent.len()];
    let mut order = Vec::with_capacity(parent.len());
    let mut path = Vec::new();
    for start in 0..parent.len() {
        let mut at = Some(start);
        while let Some(i) = at.filter(|&i| !placed[i]) {
            placed[i] = true;
            path.push(i);
            at = parent[i];
        }
        order.extend(path.drain(..).rev());
    }
    order
}

#[cfg(test)]
mod tests;
