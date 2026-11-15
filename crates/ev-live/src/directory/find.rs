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
//! ancestors, and finds the row in `shown` with a search over trees
//! (`SidebarRow::order_against`, which reads the tree's root only) plus a
//! look at the rows of the session's own tree in view. While a filter
//! rebuilds the rows whole (a search, a project or a machine) the trees
//! of the view are not those of the sessions' ancestry, so the rows are
//! searched in order instead: the filtered view holds only what matched.

use std::sync::Arc;

use crate::tree::Tree;

use super::{Directory, DirectorySnap, SessionKey, SessionStatus, Summary};

/// Where a session is, as a snapshot has it.
#[derive(Clone, Debug)]
pub struct Found {
    /// The session as the directory holds it.
    pub summary: Arc<Summary>,
    /// The index of its row in [`DirectorySnap::shown`], when the sidebar
    /// lists it.
    pub shown: Option<usize>,
    /// What keeps it out of the rows; empty when it is listed.
    pub hiding: Hiding,
}

/// What keeps a session out of the sidebar's rows. Each cause is judged
/// alone, as the old viewer clears only the scopes that exclude a
/// session it reveals.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// independent causes, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Hiding {
    /// The machine menu names another machine.
    pub machine: bool,
    /// The project menu names another project.
    pub project: bool,
    /// A word of the search is not in its title, machine or project.
    pub query: bool,
    /// The sidebar leaves out closed sessions and what they started, and
    /// this one, or one above it, is closed. No filter the reader can
    /// clear shows it.
    pub closed: bool,
    /// When the row is out for no other cause, or the filters may be
    /// cleared and leave it out still: the ancestors, nearest first,
    /// whose fold or preview limit may hide it. Opening them (`Hub::
    /// fold_children` false, `Hub::expand_children` true) shows it.
    pub ancestors: Vec<SessionKey>,
}

impl Hiding {
    /// Whether a filter the reader sets hides the session.
    pub fn filtered(&self) -> bool {
        self.machine || self.project || self.query
    }
}

impl DirectorySnap {
    /// The session `key` as the directory holds it: O(log n).
    pub fn session(&self, key: &SessionKey) -> Option<&Arc<Summary>> {
        let at = self.index.partition_point(|s| s.key < *key);
        self.index.get(at).filter(|s| s.key == *key)
    }

    /// Where the session `key` is and what hides it, or `None` for a
    /// session the directory does not hold. It costs O(log n), the
    /// session's ancestors, and the rows of its own tree in view.
    pub fn find(&self, key: &SessionKey) -> Option<Found> {
        let summary = Arc::clone(self.session(key)?);
        // the session's ancestors, nearest first: as many levels as its
        // depth says (a cut member of a cycle is a root)
        let mut above: Vec<Arc<Summary>> = Vec::new();
        let mut at = Arc::clone(&summary);
        for _ in 0..summary.depth {
            let Some(parent) = at.parent.as_ref().and_then(|key| self.session(key)) else {
                break;
            };
            above.push(Arc::clone(parent));
            at = Arc::clone(parent);
        }
        let filter = &*self.filter;
        let project = above.last().unwrap_or(&summary).project.clone();
        let words = filter.words();
        let project = project.as_deref();
        let closed = filter.hide_closed
            && (summary.status == SessionStatus::Closed
                || above.iter().any(|s| s.status == SessionStatus::Closed));
        let mut hiding = Hiding {
            machine: filter.machine_excludes(&summary),
            project: filter.project_excludes(project),
            query: filter.query_excludes(&summary, project, &words),
            closed,
            ancestors: Vec::new(),
        };
        let listed = if hiding.closed || hiding.filtered() {
            None
        } else {
            self.row_of(&summary, &above, project, &words)
        };
        if listed.is_none() {
            hiding.ancestors = above.iter().map(|s| s.key.clone()).collect();
        }
        Some(Found {
            summary,
            shown: listed,
            hiding,
        })
    }

    /// The index in `shown` of the row of `summary`, whose ancestors are
    /// `above`.
    fn row_of(
        &self,
        summary: &Arc<Summary>,
        above: &[Arc<Summary>],
        project: Option<&str>,
        words: &[String],
    ) -> Option<usize> {
        let filter = &*self.filter;
        if !filter.incremental() {
            // the view nests what matched: its trees are not the
            // sessions' own
            return self
                .shown
                .iter()
                .position(|row| row.session().is_some_and(|s| s.key == summary.key));
        }
        // the outermost session of the chain the view lists: the root of
        // the ancestry, which every session of an incremental view has
        let top = above.last().unwrap_or(summary);
        debug_assert!(filter.matches(top, project, words));
        let from = self
            .shown
            .partition_point(|row| row.order_against(top).is_lt());
        self.shown
            .range(from..self.shown.len())
            .take_while(|row| row.root.key == top.key)
            .position(|row| row.session().is_some_and(|s| s.key == summary.key))
            .map(|at| from + at)
    }
}

/// The directory's sessions by key, and whether it is in step with the map.
#[derive(Default)]
pub(super) struct KeyIndex {
    pub(super) tree: Tree<Arc<Summary>>,
    /// A batch changed many sessions: the tree is built again from the
    /// map instead of edited a session at a time.
    pub(super) stale: bool,
    /// A relist is putting most of the sessions.
    pub(super) bulk: bool,
}

impl Directory {
    /// Puts `summary` in the index, in place of the session's old one.
    pub(super) fn index_put(&mut self, summary: &Arc<Summary>) {
        if self.stale_order || self.index.bulk || self.index.stale {
            self.index.stale = true;
            return;
        }
        let at = self.index.tree.partition_point(|s| s.key < summary.key);
        if self
            .index
            .tree
            .get(at)
            .is_some_and(|s| s.key == summary.key)
        {
            self.index.tree.set(at, Arc::clone(summary));
        } else {
            self.index.tree.splice(at..at, [Arc::clone(summary)]);
        }
    }

    /// Takes the session `key` out of the index.
    pub(super) fn index_remove(&mut self, key: &SessionKey) {
        if self.stale_order || self.index.bulk || self.index.stale {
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
        let mut all: Vec<Arc<Summary>> = self
            .by_key
            .values()
            .map(|entry| Arc::clone(&entry.summary))
            .collect();
        all.sort_unstable_by(|a, b| a.key.cmp(&b.key));
        self.index.tree = all.into_iter().collect();
        self.index.stale = false;
    }
}
