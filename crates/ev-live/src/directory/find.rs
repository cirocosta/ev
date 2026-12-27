//! Finding a session by key: is it listed in the sidebar's rows, where,
//! and if not, what hides it.
//!
//! The rows are ordered by sibling order, not by key, so a lookup by key
//! needs its own order. The directory keeps every session in a second
//! persistent tree sorted by key (`Directory::index`), edited where the
//! map `by_key` changes (a session put, forgotten, or restamped with a
//! new depth) and built again from the map after a batch that changed
//! many sessions or a full sort. Snapshots share it like the rows.
//!
//! [`DirectorySnap::find`] reads the session in O(log n), walks its few
//! ancestors, and finds the row of the one at the top with a binary
//! search of `shown`, which is in sibling order whatever the filter.

use std::sync::Arc;

use crate::tree::Tree;

use super::sidebar::query_excludes;
use super::sidebar::{Filter, Hider};
use super::{Directory, DirectorySnap, Entry, SessionKey, SessionStatus, Summary, sibling_order};

/// Where a session is, as a snapshot has it.
#[derive(Clone, Debug)]
pub struct Found {
    /// The session as the directory holds it.
    pub summary: Arc<Summary>,
    /// The index in [`DirectorySnap::shown`] of the row that stands for
    /// it, the row of the session at the top of its tree, when listed.
    pub shown: Option<usize>,
    /// What keeps that row out; empty when it is listed.
    pub hiding: Hiding,
}

/// What keeps a session's row out of the sidebar. Each cause is judged
/// alone, so that a reveal clears only the scopes that exclude it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// independent causes, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Hiding {
    /// The machine menu names another machine.
    pub machine: bool,
    /// The organization label filter excludes the top session.
    pub label: bool,
    /// A word of the search is in no session of its tree.
    pub query: bool,
    /// The sidebar leaves out closed sessions and what they started, and
    /// this one, or one above it, is closed. No filter the reader can
    /// clear shows it.
    pub closed: bool,
    /// The top session is the machine's assistant, which is never listed.
    pub assistant: bool,
}

impl Hiding {
    /// Whether a filter the reader sets hides the session.
    pub fn filtered(&self) -> bool {
        self.machine || self.label || self.query
    }
}

impl DirectorySnap {
    /// The session `key` as the directory holds it: O(log n).
    pub fn session(&self, key: &SessionKey) -> Option<&Arc<Summary>> {
        let at = self.index.partition_point(|s| s.key < *key);
        self.index.get(at).filter(|s| s.key == *key)
    }

    /// The session at the top of the tree of `summary`: itself for a top
    /// session.
    pub fn top<'a>(&'a self, summary: &'a Arc<Summary>) -> &'a Arc<Summary> {
        // as many levels as its depth says (a cut member of a cycle is a
        // root)
        let mut at = summary;
        for _ in 0..summary.depth {
            let Some(parent) = at.parent.as_ref().and_then(|key| self.session(key)) else {
                break;
            };
            at = parent;
        }
        at
    }

    /// The index in `shown` of the row of the top session `top`.
    pub fn row_of(&self, top: &Summary) -> Option<usize> {
        let at = self
            .shown
            .partition_point(|row| row.order_against(top).is_lt());
        self.shown
            .get(at)
            .is_some_and(|row| row.summary.key == top.key)
            .then_some(at)
    }

    /// Where the session `key` is and what hides it, or `None` for a
    /// session the directory does not hold. It costs O(log n) and the
    /// session's ancestors. A search that leaves a session out may also
    /// need to scan its top session's descendants, or all rows if a
    /// parent chain exceeds the depth limit.
    pub fn find(&self, key: &SessionKey) -> Option<Found> {
        let summary = Arc::clone(self.session(key)?);
        let top = self.top(&summary);
        let shown = self.row_of(top);
        let hiding = self.hiding(&summary, top, &self.filter, shown.is_some());
        Some(Found {
            summary,
            shown,
            hiding,
        })
    }

    /// What hides a session's top row under the reader's current choices,
    /// which may not have been published as the sidebar's filter yet.
    pub fn hiding_for(&self, key: &SessionKey, filter: &Filter) -> Option<Hiding> {
        let summary = self.session(key)?;
        let top = self.top(summary);
        let shown = *self.filter == *filter && self.row_of(top).is_some();
        Some(self.hiding(summary, top, filter, shown))
    }

    fn hiding(
        &self,
        summary: &Arc<Summary>,
        top: &Arc<Summary>,
        filter: &Filter,
        shown: bool,
    ) -> Hiding {
        let mut closed = false;
        if filter.hide_closed {
            let mut at = summary;
            for _ in 0..=summary.depth {
                closed |= at.status == SessionStatus::Closed;
                let Some(parent) = at.parent.as_ref().and_then(|key| self.session(key)) else {
                    break;
                };
                at = parent;
            }
        }
        let mut hiding = Hiding {
            closed,
            assistant: top.is_assistant(),
            ..Hiding::default()
        };
        if !shown && !top.is_assistant() {
            hiding.machine = filter.machine_excludes(top);
            hiding.label = filter.label_excludes(top);
            let words = filter.words();
            // nothing to clear for a top session that is closed and hidden
            let archived = filter.hide_closed && top.status == SessionStatus::Closed;
            hiding.query = !(words.is_empty()
                || archived
                || !query_excludes(top, &words)
                || self.tree_matches(top, &words, filter.hide_closed));
        }
        hiding
    }

    /// Whether the search keeps the tree of `top` for one of its sessions.
    /// What is closed and hidden cannot be what matches.
    fn tree_matches(&self, top: &Arc<Summary>, words: &[String], hide_closed: bool) -> bool {
        // A root and all its descendants sort together. Probe by the root
        // so the search lands at the start of its group.
        let at = self
            .rows
            .partition_point(|row| sibling_order(self.top(row), top).is_lt());
        // Depth saturates at 255. On a deeper chain, top() can still be a
        // child, so check the key before trusting the search.
        let start = if self.rows.get(at).is_some_and(|row| row.key == top.key) {
            at
        } else {
            0
        };
        let mut hider = Hider::default();
        self.rows
            .range(start..self.rows.len())
            .skip_while(|s| s.key != top.key)
            .enumerate()
            .take_while(|(at, s)| *at == 0 || s.depth > 0)
            .filter(|(_, s)| !(hide_closed && hider.hides(s)))
            .any(|(_, s)| !query_excludes(s, words))
    }
}

/// The directory's sessions by key, and whether it is in step with the map.
#[derive(Default)]
pub(super) struct KeyIndex {
    pub(super) tree: Tree<Arc<Summary>>,
    /// The tree needs a rebuild from the map instead of individual edits.
    pub(super) stale: bool,
}

impl KeyIndex {
    /// Updates usually keep the same key order. Check the remembered
    /// position before searching, since other sessions can come and go.
    pub(super) fn put(&mut self, entry: &mut Entry, stale_order: bool) {
        if stale_order || self.stale {
            self.stale = true;
            return;
        }
        let summary = &entry.summary;
        let mut at = entry.position as usize;
        if self.tree.get(at).is_none_or(|s| s.key != summary.key) {
            at = self.tree.partition_point(|s| s.key < summary.key);
            entry.position = u32::try_from(at).unwrap_or(u32::MAX);
            if self.tree.get(at).is_none_or(|s| s.key != summary.key) {
                self.tree.splice(at..at, [Arc::clone(summary)]);
                return;
            }
        }
        self.tree.set(at, Arc::clone(summary));
    }
}

impl Directory {
    /// Takes the session `key` out of the index.
    pub(super) fn index_remove(&mut self, key: &SessionKey) {
        if self.stale_order || self.index.stale {
            self.index.stale = true;
            return;
        }
        let at = self.index.tree.partition_point(|s| s.key < *key);
        if self.index.tree.get(at).is_some_and(|s| s.key == *key) {
            self.index.tree.splice(at..at + 1, std::iter::empty());
        }
    }

    /// Builds the index again from the map when a batch left it stale.
    pub(super) fn sync_index(&mut self) {
        if !self.index.stale {
            return;
        }
        let mut all: Vec<_> = self.by_key.iter_mut().collect();
        all.sort_unstable_by_key(|(key, _)| *key);
        self.index.tree = all
            .into_iter()
            .enumerate()
            .map(|(at, (_, entry))| {
                entry.position = u32::try_from(at).unwrap_or(u32::MAX);
                Arc::clone(&entry.summary)
            })
            .collect();
        self.index.stale = false;
    }
}
