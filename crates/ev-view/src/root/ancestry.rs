//! Which listed conversations started which, as the sidebar nests them:
//! a subagent under the session that delegated it, and a fork or an
//! aside under the conversation it came from. Provenance only shapes
//! the list; archive and delete follow subagent ownership alone.

use std::collections::HashSet;

use ev_client::SessionInfo;
use rustc_hash::FxHashMap;

use super::Key;
use super::listing::{Entry, archived};
use crate::attention::{self, Mark, Seen};

/// The deepest indentation; deeper conversations share it.
pub(super) const DEPTH: u8 = 3;

/// How far each level of a branch sits in, as in the files tree.
pub(super) const STEP: f32 = 14.;

/// The conversation `s` came from: the session that delegated it, or
/// else the one it forked from. An aside is a fork.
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

/// The conversations of one listing scope as trees, by their index in
/// it. Every conversation is in exactly one tree. An archived fork or
/// aside starts its own tree, so it shows with the archived ones rather
/// than inline under a live origin.
pub(super) struct Forest<'a> {
    entries: &'a [Entry<'a>],
    index: FxHashMap<(&'a str, &'a str), usize>,
    parent: Vec<Option<usize>>,
    /// The children of `i` are `kids[first[i]..first[i + 1]]`, in
    /// listing order.
    first: Vec<usize>,
    kids: Vec<usize>,
    roots: Vec<usize>,
    /// Archived, or delegated by a conversation that is.
    gone: Vec<bool>,
    marks: Vec<Mark>,
    /// Whether the reader unfolded each branch.
    open: Vec<bool>,
    descendants: Vec<usize>,
    /// The most pressing mark among each conversation's descendants.
    hidden: Vec<Mark>,
    /// Over each subtree, its root included: how many are not gone, how
    /// many need the reader, and whether one runs.
    live: Vec<usize>,
    needing: Vec<usize>,
    running: Vec<bool>,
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

impl<'a> Forest<'a> {
    /// The trees of `entries`, or `None` when none came from another.
    pub(super) fn new(entries: &'a [Entry<'a>], seen: &Seen) -> Option<Self> {
        if entries.iter().all(|(_, s)| origin(s).is_none()) {
            return None;
        }
        let n = entries.len();
        let mut index = FxHashMap::default();
        index.reserve(n);
        for (i, &(machine, s)) in entries.iter().enumerate() {
            // a repeated listing keeps the first; `find` tells them apart.
            index.entry((machine, s.id.as_str())).or_insert(i);
        }
        // ids are random: an id listed once names its conversation even
        // when a link names its machine differently, or not at all. most
        // links resolve on their own machine, so this waits for one that
        // does not.
        let mut by_id: Option<FxHashMap<&str, Option<usize>>> = None;
        let mut parent: Vec<Option<usize>> = Vec::with_capacity(n);
        for &(machine, s) in entries {
            parent.push(origin(s).and_then(|id| {
                index.get(&(machine, id)).copied().or_else(|| {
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
        let marks: Vec<Mark> = entries
            .iter()
            .map(|&(m, s)| attention::mark(m, s, Some(seen)))
            .collect();
        let mut descendants = vec![0; n];
        let mut hidden = vec![Mark::Quiet; n];
        let mut live: Vec<usize> = gone.iter().map(|&g| usize::from(!g)).collect();
        let mut needing: Vec<usize> = marks.iter().map(|m| usize::from(m.needs_you())).collect();
        let mut running: Vec<bool> = marks.iter().map(|&m| m == Mark::Running).collect();
        for &i in order.iter().rev() {
            if let Some(p) = parent[i] {
                descendants[p] += descendants[i] + 1;
                // marks order most pressing first.
                hidden[p] = hidden[p].min(hidden[i]).min(marks[i]);
                live[p] += live[i];
                needing[p] += needing[i];
                running[p] |= running[i];
            }
        }
        Some(Self {
            entries,
            index,
            parent,
            first,
            kids,
            roots,
            gone,
            marks,
            open: vec![false; n],
            descendants,
            hidden,
            live,
            needing,
            running,
        })
    }

    /// Unfolds the branches the reader unfolded, by one lookup each.
    pub(super) fn unfold(&mut self, unfolded: &HashSet<Key>) {
        for (machine, id) in unfolded {
            if let Some(&i) = self.index.get(&(machine.as_str(), id.as_str())) {
                self.open[i] = true;
            }
        }
    }

    /// Where `entry` is, by identity: a repeated listing of a key is not
    /// its first.
    pub(super) fn find(&self, (machine, s): Entry) -> Option<usize> {
        let i = *self.index.get(&(machine, s.id.as_str()))?;
        std::ptr::eq(self.entries[i].1, s).then_some(i)
    }

    /// The conversations that start a tree, in listing order.
    pub(super) fn roots(&self) -> impl Iterator<Item = Entry<'a>> + '_ {
        self.roots.iter().map(|&i| self.entries[i])
    }

    /// The conversations that `i` came from, nearest first.
    pub(super) fn ancestors(&self, i: usize) -> impl Iterator<Item = usize> + '_ {
        std::iter::successors(self.parent[i], |&p| self.parent[p])
    }

    /// The root of `i`'s tree, and whether it is archived.
    pub(super) fn top(&self, i: usize) -> (Entry<'a>, bool) {
        let top = self.ancestors(i).last().unwrap_or(i);
        (self.entries[top], self.gone[top])
    }

    /// How many live conversations the trees of `roots` hold, or how
    /// many they hold at all once every one closed, as a project counts.
    pub(super) fn live_count(&self, roots: &[Entry]) -> usize {
        let (live, all) = roots
            .iter()
            .filter_map(|&entry| self.find(entry))
            .fold((0, 0), |(live, all), i| {
                (live + self.live[i], all + self.descendants[i] + 1)
            });
        if live == 0 { all } else { live }
    }

    /// How many in the trees of `roots` need the reader, and whether
    /// one runs.
    pub(super) fn tally(&self, roots: &[Entry]) -> (usize, bool) {
        roots
            .iter()
            .filter_map(|&entry| self.find(entry))
            .fold((0, false), |(needing, running), i| {
                (needing + self.needing[i], running || self.running[i])
            })
    }

    /// Visits the tree at `root` depth first, into the unfolded branches.
    pub(super) fn walk(&self, root: usize, mut visit: impl FnMut(Node<'a>)) {
        // a leaf, the common case, takes no stack.
        let mut stack = Vec::new();
        let mut next = Some((root, 0usize));
        while let Some((i, depth)) = next.take().or_else(|| stack.pop()) {
            let entry = self.entries[i];
            let kids = &self.kids[self.first[i]..self.first[i + 1]];
            let open = !kids.is_empty() && self.open[i];
            visit(Node {
                entry,
                mark: self.marks[i],
                depth: u8::try_from(depth).unwrap_or(u8::MAX).min(DEPTH),
                descendants: self.descendants[i],
                open,
                hidden: if open { Mark::Quiet } else { self.hidden[i] },
                origin_gone: self.gone[i] && !archived(entry.1),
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
