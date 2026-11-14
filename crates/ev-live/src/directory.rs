//! The directory: a summary of every session, sorted and nested, rebuilt
//! on the runtime so the UI pays only for the rows in view.
//!
//! Contract: rows are in path order. Siblings sort by attention first
//! (approval or question), then running, then `updated` descending, then
//! key; a child follows its parent directly (depth + 1) and an orphan
//! whose parent is not listed is a root. A new listing reuses the
//! `Arc<Summary>` of each session whose fields did not change, and edits
//! the published tree in place, so [`Tree::diff`] between two snapshots
//! is small when few sessions changed.
//!
//! How: a change to one session (a field, a move, an add, a remove with
//! no children) is placed by binary search over the rows, comparing
//! ancestor paths, so it costs O(log n) per session. A change that
//! re-parents, or that adds or removes a session other sessions name as
//! parent, sorts everything once (O(n log n)) and edits the tree to match
//! by identity. A listing that changes more than a quarter of the
//! sessions does the same. Limits: a chain deeper than 255 parents is
//! cut; a parent cycle makes its members roots.

use std::cmp::Ordering;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ev_client::{SESSION_APPROVAL, SESSION_CLOSED, SESSION_QUESTION, SESSION_RUNNING, SessionInfo};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::tree::Tree;

mod order;
#[cfg(test)]
mod tests;

/// A session on a machine. The strings are interned so the many keys of
/// one machine share storage and compare by pointer first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionKey {
    pub machine: Arc<str>,
    pub id: Arc<str>,
}

impl SessionKey {
    /// A key from two plain strings (not interned).
    pub fn new(machine: &str, id: &str) -> Self {
        Self {
            machine: machine.into(),
            id: id.into(),
        }
    }
}

impl Hash for SessionKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // ids are unique enough; hashing the machine too would only cost.
        self.id.hash(state);
    }
}

impl Ord for SessionKey {
    fn cmp(&self, other: &Self) -> Ordering {
        self.machine
            .cmp(&other.machine)
            .then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialOrd for SessionKey {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Shares one `Arc<str>` per distinct string.
#[derive(Default)]
pub struct Interner {
    seen: FxHashSet<Arc<str>>,
}

impl Interner {
    /// The shared copy of `text`.
    pub fn intern(&mut self, text: &str) -> Arc<str> {
        if let Some(shared) = self.seen.get(text) {
            return Arc::clone(shared);
        }
        let shared: Arc<str> = text.into();
        self.seen.insert(Arc::clone(&shared));
        shared
    }
}

/// What a session is doing, as the directory sorts it.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SessionStatus {
    Idle,
    Running,
    Approval,
    Question,
    Closed,
}

impl SessionStatus {
    /// The status a server names; an unknown name is idle.
    pub fn from_name(name: &str) -> Self {
        match name {
            SESSION_RUNNING => Self::Running,
            SESSION_APPROVAL => Self::Approval,
            SESSION_QUESTION => Self::Question,
            SESSION_CLOSED => Self::Closed,
            _ => Self::Idle,
        }
    }

    /// Sessions that wait for a person sort first, then running ones.
    fn rank(self) -> u8 {
        match self {
            Self::Approval | Self::Question => 0,
            Self::Running => 1,
            Self::Idle | Self::Closed => 2,
        }
    }

    fn waiting(self) -> bool {
        self.rank() == 0
    }
}

/// One session's row in the directory. `depth` is set by the directory
/// from the parent chain; a source's value is ignored.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    pub key: SessionKey,
    pub title: Arc<str>,
    pub status: SessionStatus,
    pub updated_ms: i64,
    pub parent: Option<SessionKey>,
    pub depth: u8,
    pub cwd: Arc<str>,
    pub activity: Arc<str>,
}

impl Summary {
    /// The summary of a listing entry of `machine`, with strings taken
    /// from `strings`.
    pub fn from_info(machine: &Arc<str>, info: &SessionInfo, strings: &mut Interner) -> Self {
        let parent = info.parent.as_ref().map(|p| SessionKey {
            machine: if p.machine.is_empty() {
                Arc::clone(machine)
            } else {
                strings.intern(&p.machine)
            },
            id: strings.intern(&p.session),
        });
        Self {
            key: SessionKey {
                machine: Arc::clone(machine),
                id: strings.intern(&info.id),
            },
            title: info.display_title().into(),
            status: SessionStatus::from_name(&info.status),
            updated_ms: info.updated.timestamp_millis(),
            parent,
            depth: 0,
            cwd: strings.intern(&info.cwd),
            activity: strings.intern(&info.activity),
        }
    }

    /// Whether every field a source sets is equal; `depth` is the
    /// directory's.
    fn same_fields(&self, other: &Self) -> bool {
        self.status == other.status
            && self.updated_ms == other.updated_ms
            && self.key == other.key
            && self.parent == other.parent
            && self.title == other.title
            && self.cwd == other.cwd
            && self.activity == other.activity
    }
}

/// The order of two siblings.
fn sibling_order(a: &Summary, b: &Summary) -> Ordering {
    a.status
        .rank()
        .cmp(&b.status.rank())
        .then_with(|| b.updated_ms.cmp(&a.updated_ms))
        .then_with(|| a.key.cmp(&b.key))
}

/// One summary change from a push stream.
#[derive(Clone, Debug, PartialEq)]
pub enum SummaryChange {
    Upsert(Summary),
    Remove(SessionKey),
}

/// What a source reports about the directory: every session, or changes.
#[derive(Clone, Debug, PartialEq)]
pub enum DirectoryUpdate {
    Listing(Vec<Summary>),
    Changes(Vec<SummaryChange>),
}

/// A published directory.
#[derive(Clone, Debug)]
pub struct DirectorySnap {
    pub rows: Tree<Arc<Summary>>,
    pub running: u32,
    pub waiting: u32,
    pub total: u32,
    /// Counts the snapshots built, so a reader can tell two apart.
    pub generation: u64,
}

struct Entry {
    summary: Arc<Summary>,
    /// The listing that last named the session.
    mark: u32,
}

/// The directory's state, owned by one runtime task.
#[derive(Default)]
pub struct Directory {
    by_key: FxHashMap<SessionKey, Entry>,
    rows: Tree<Arc<Summary>>,
    /// How many sessions name a key as their parent, listed or not.
    children: FxHashMap<SessionKey, u32>,
    running: u32,
    waiting: u32,
    generation: u64,
    mark: u32,
}

impl Directory {
    /// An empty directory.
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of sessions.
    pub fn len(&self) -> usize {
        self.by_key.len()
    }

    /// Whether no session is known.
    pub fn is_empty(&self) -> bool {
        self.by_key.is_empty()
    }

    /// The current rows, a clone that shares every node.
    pub fn rows(&self) -> Tree<Arc<Summary>> {
        self.rows.clone()
    }

    /// A snapshot of the current state.
    pub fn snapshot(&mut self) -> Arc<DirectorySnap> {
        self.generation += 1;
        Arc::new(DirectorySnap {
            rows: self.rows.clone(),
            running: self.running,
            waiting: self.waiting,
            total: u32::try_from(self.by_key.len()).unwrap_or(u32::MAX),
            generation: self.generation,
        })
    }

    /// Takes a full listing: sessions it lacks are removed, those it
    /// changed are upserted, and every other session keeps its
    /// `Arc<Summary>`. Nothing is allocated for an unchanged session.
    pub fn relist(&mut self, listing: &[Summary]) {
        self.mark = self.mark.wrapping_add(1);
        let mark = self.mark;
        let mut changed: Vec<&Summary> = Vec::new();
        let mut seen = 0;
        for incoming in listing {
            match self.by_key.get_mut(&incoming.key) {
                Some(entry) => {
                    if entry.mark != mark {
                        seen += 1;
                    }
                    entry.mark = mark;
                    if !entry.summary.same_fields(incoming) {
                        changed.push(incoming);
                    }
                }
                None => changed.push(incoming),
            }
        }
        let gone: Vec<SessionKey> = if seen < self.by_key.len() {
            self.by_key
                .iter()
                .filter(|(_, e)| e.mark != mark)
                .map(|(key, _)| key.clone())
                .collect()
        } else {
            Vec::new()
        };
        if self.rows.is_empty() || (changed.len() + gone.len()) * 4 > self.by_key.len() {
            for incoming in changed {
                self.put(incoming.clone(), mark);
            }
            for key in &gone {
                self.forget(key);
            }
            self.reorder();
            return;
        }
        for incoming in changed {
            self.upsert(incoming.clone());
        }
        for key in &gone {
            self.remove(key);
        }
    }

    /// Applies changes from a push stream, each placed in O(log n).
    pub fn apply(&mut self, changes: &[SummaryChange]) {
        for change in changes {
            match change {
                SummaryChange::Upsert(summary) => self.upsert(summary.clone()),
                SummaryChange::Remove(key) => self.remove(key),
            }
        }
    }

    fn count(&mut self, status: SessionStatus, add: bool) {
        let counter = if status == SessionStatus::Running {
            &mut self.running
        } else if status.waiting() {
            &mut self.waiting
        } else {
            return;
        };
        *counter = if add {
            *counter + 1
        } else {
            counter.saturating_sub(1)
        };
    }

    fn child_of(&mut self, parent: Option<&SessionKey>, add: bool) {
        let Some(parent) = parent else { return };
        if add {
            *self.children.entry(parent.clone()).or_default() += 1;
        } else if let Some(count) = self.children.get_mut(parent) {
            *count -= 1;
            if *count == 0 {
                self.children.remove(parent);
            }
        }
    }

    /// The depth `incoming` has under its parent now: one more than the
    /// parent's, or zero for a root.
    fn depth_under(&self, incoming: &Summary) -> u8 {
        incoming
            .parent
            .as_ref()
            .filter(|parent| **parent != incoming.key)
            .and_then(|parent| self.by_key.get(parent))
            .and_then(|entry| entry.summary.depth.checked_add(1))
            .unwrap_or(0)
    }

    /// Stores `incoming` in the map, with counters and parent counts,
    /// without placing it in the rows. Returns the summary it replaced.
    fn put(&mut self, mut incoming: Summary, mark: u32) -> Option<Arc<Summary>> {
        incoming.depth = self.depth_under(&incoming);
        self.count(incoming.status, true);
        self.child_of(incoming.parent.as_ref(), true);
        let summary = Arc::new(incoming);
        let old = self
            .by_key
            .insert(
                summary.key.clone(),
                Entry {
                    summary: Arc::clone(&summary),
                    mark,
                },
            )
            .map(|entry| entry.summary);
        if let Some(old) = &old {
            self.count(old.status, false);
            self.child_of(old.parent.as_ref(), false);
        }
        old
    }

    fn forget(&mut self, key: &SessionKey) -> Option<Arc<Summary>> {
        let entry = self.by_key.remove(key)?;
        self.count(entry.summary.status, false);
        self.child_of(entry.summary.parent.as_ref(), false);
        Some(entry.summary)
    }

    /// Adds or replaces one session.
    fn upsert(&mut self, mut incoming: Summary) {
        incoming.depth = self.depth_under(&incoming);
        let old = self
            .by_key
            .get(&incoming.key)
            .map(|e| Arc::clone(&e.summary));
        let Some(old) = old else {
            // a new session that others already name as parent would
            // nest them: that is a re-sort.
            let nests = self.children.contains_key(&incoming.key);
            let key = incoming.key.clone();
            self.put(incoming, self.mark);
            if nests || !self.place_new(&key) {
                self.reorder();
            }
            return;
        };
        if *old == incoming {
            return;
        }
        let in_place = old.parent == incoming.parent
            && old.depth == incoming.depth
            && sibling_order(&old, &incoming) == Ordering::Equal;
        let moves = old.parent == incoming.parent && old.depth == incoming.depth;
        let key = incoming.key.clone();
        self.put(incoming, self.mark);
        let placed = if in_place {
            self.replace_in_place(&old, &key)
        } else if moves {
            self.move_block(&old, &key)
        } else {
            false
        };
        if !placed {
            self.reorder();
        }
    }

    /// Removes one session; its children, if any, become roots.
    fn remove(&mut self, key: &SessionKey) {
        let Some(old) = self.by_key.get(key).map(|e| Arc::clone(&e.summary)) else {
            return;
        };
        let nested = self.children.contains_key(key);
        let at = self.find(&old);
        self.forget(key);
        match at {
            Some(at) if !nested => self.rows.splice(at..at + 1, std::iter::empty()),
            _ => self.reorder(),
        }
    }

    fn replace_in_place(&mut self, old: &Summary, key: &SessionKey) -> bool {
        let Some(at) = self.find(old) else {
            return false;
        };
        let Some(entry) = self.by_key.get(key) else {
            return false;
        };
        self.rows.set(at, Arc::clone(&entry.summary));
        true
    }

    /// Moves a session and its descendants to where the new summary
    /// sorts.
    fn move_block(&mut self, old: &Summary, key: &SessionKey) -> bool {
        let Some(at) = self.find(old) else {
            return false;
        };
        let Some(new) = self.by_key.get(key).map(|e| Arc::clone(&e.summary)) else {
            return false;
        };
        let size = 1 + self
            .rows
            .range(at + 1..self.rows.len())
            .take_while(|row| row.depth > old.depth)
            .count();
        let mut block: Vec<Arc<Summary>> = self.rows.range(at..at + size).cloned().collect();
        block[0] = new;
        self.rows.splice(at..at + size, std::iter::empty());
        let to = self.lower_bound(&block[0]);
        self.rows.splice(to..to, block);
        true
    }

    /// Inserts a session that is in the map but not in the rows.
    fn place_new(&mut self, key: &SessionKey) -> bool {
        let Some(new) = self.by_key.get(key).map(|e| Arc::clone(&e.summary)) else {
            return false;
        };
        let to = self.lower_bound(&new);
        self.rows.splice(to..to, [new]);
        true
    }

    /// The ancestor of `summary` that is `up` levels above it (itself
    /// for zero), or the highest one the map still holds.
    fn ancestor<'a>(&'a self, summary: &'a Summary, up: usize) -> &'a Summary {
        let mut current = summary;
        for _ in 0..up {
            match current.parent.as_ref().and_then(|key| self.by_key.get(key)) {
                Some(parent) => current = &parent.summary,
                None => break,
            }
        }
        current
    }

    /// The order of two rows: their ancestor chains compare level by
    /// level from the root, and an ancestor sorts before its descendants.
    /// Chains are a few levels, so walking up per level costs less than
    /// storing them.
    fn path_order(&self, a: &Summary, b: &Summary) -> Ordering {
        let (depth_a, depth_b) = (usize::from(a.depth), usize::from(b.depth));
        for level in 0..=depth_a.min(depth_b) {
            let order = sibling_order(
                self.ancestor(a, depth_a - level),
                self.ancestor(b, depth_b - level),
            );
            if order != Ordering::Equal {
                return order;
            }
        }
        depth_a.cmp(&depth_b)
    }

    /// The first row index that does not sort before `target`.
    fn lower_bound(&self, target: &Summary) -> usize {
        let (mut low, mut high) = (0, self.rows.len());
        while low < high {
            let mid = low + (high - low) / 2;
            match self.rows.get(mid) {
                Some(row) if self.path_order(row, target) == Ordering::Less => low = mid + 1,
                _ => high = mid,
            }
        }
        low
    }

    /// Where `summary`, as the rows hold it, sits.
    fn find(&self, summary: &Summary) -> Option<usize> {
        let at = self.lower_bound(summary);
        self.rows
            .get(at)
            .filter(|row| row.key == summary.key)
            .map(|_| at)
    }
}
