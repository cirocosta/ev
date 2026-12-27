//! Sparse, generation-bound agent-label dependencies. A directory title
//! change is not a feed-row change: visit only referenced children, and
//! invalidate only the rows whose displayed names actually change.

use std::sync::Arc;

use ev_live::{DirectorySnap, Row, RowBody, SessionKey};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::feed::model::AgentNames;

/// Current name authority, shared by every pane in the window. The reader
/// keeps only resolved titles, not this global directory and tab snapshot.
pub(crate) struct AgentAuthority {
    // A feed can skip label work without retaining a stale directory.
    pub(super) revision: Arc<()>,
    directory: Arc<DirectorySnap>,
    loaded: Arc<[(SessionKey, SessionKey, Arc<str>)]>,
}

impl AgentAuthority {
    pub(crate) fn update<'a, I: Iterator<Item = (&'a SessionKey, &'a SessionKey, &'a str)>>(
        old: Option<&Arc<Self>>,
        directory: Arc<DirectorySnap>,
        loaded: impl Fn() -> I,
    ) -> Option<Arc<Self>> {
        let same_loaded = old.is_some_and(|old| {
            let mut current = loaded();
            old.loaded.iter().all(|(key, parent, title)| {
                current
                    .next()
                    .is_some_and(|(current_key, current_parent, current_title)| {
                        current_key == key
                            && current_parent == parent
                            && current_title == title.as_ref()
                    })
            }) && current.next().is_none()
        });
        if same_loaded && old.is_some_and(|old| Arc::ptr_eq(&old.directory, &directory)) {
            return None;
        }
        let revision = old
            .filter(|old| same_loaded && old.directory.same_child_names(&directory))
            .map_or_else(Arc::default, |old| Arc::clone(&old.revision));
        let loaded = if let Some(old) = old.filter(|_| same_loaded) {
            Arc::clone(&old.loaded)
        } else {
            loaded()
                .map(|(key, parent, title)| (key.clone(), parent.clone(), title.into()))
                .collect()
        };
        Some(Arc::new(Self {
            directory,
            loaded,
            revision,
        }))
    }

    /// Only exact parent/child authority can supply the title. The short
    /// ID is the fallback even if a directory row for that ID exists.
    fn title(&self, parent: &SessionKey, child: &SessionKey) -> Option<&Arc<str>> {
        self.loaded
            .iter()
            .find(|(key, owner, _)| key == child && owner == parent)
            .map(|(_, _, title)| title)
            .or_else(|| {
                self.directory
                    .session(child)
                    .filter(|row| row.parent.as_ref() == Some(parent))
                    .map(|row| &row.title)
            })
            .filter(|title| !title.trim().is_empty() && title.as_ref() != super::short(&child.id))
    }
}

/// Referenced routes -> affected row IDs, for exactly the rows shown by
/// the list. IDs survive index shifts; replacing/replaying rows subtracts
/// the old dependencies and adds the new ones. A large catch-up builds the
/// index with its surface, off the window thread.
#[derive(Default)]
pub(super) struct AgentRows {
    parents: FxHashMap<SessionKey, FxHashMap<SessionKey, FxHashSet<u64>>>,
}

impl AgentRows {
    pub(super) fn from_rows<'a>(rows: impl Iterator<Item = &'a Row>) -> Self {
        let mut index = Self::default();
        for row in rows {
            index.add(row);
        }
        index
    }

    pub(super) fn is_empty(&self) -> bool {
        self.parents.is_empty()
    }

    pub(super) fn add(&mut self, row: &Row) -> bool {
        let RowBody::Tool(tool) = &*row.body else {
            return false;
        };
        let Some(targets) = &tool.agent_targets else {
            return false;
        };
        let mut changed = false;
        for child in targets
            .entries
            .iter()
            .filter_map(|entry| entry.route.as_ref())
        {
            changed |= self
                .parents
                .entry(targets.parent.clone())
                .or_default()
                .entry(child.clone())
                .or_default()
                .insert(row.id.0);
        }
        changed
    }

    pub(super) fn remove(&mut self, row: &Row) -> bool {
        let RowBody::Tool(tool) = &*row.body else {
            return false;
        };
        let Some(targets) = &tool.agent_targets else {
            return false;
        };
        let Some(children) = self.parents.get_mut(&targets.parent) else {
            return false;
        };
        let mut changed = false;
        for child in targets
            .entries
            .iter()
            .filter_map(|entry| entry.route.as_ref())
        {
            if let Some(ids) = children.get_mut(child) {
                changed |= ids.remove(&row.id.0);
                if ids.is_empty() {
                    children.remove(child);
                }
            }
        }
        if children.is_empty() {
            self.parents.remove(&targets.parent);
        }
        changed
    }

    fn routes(&self) -> impl Iterator<Item = (&SessionKey, &SessionKey, &FxHashSet<u64>)> {
        self.parents.iter().flat_map(|(parent, children)| {
            children
                .iter()
                .map(move |(child, ids)| (parent, child, ids))
        })
    }

    /// No changed label and no removed title means no reader-state Arc
    /// replacement (especially while a history catch-up is in flight).
    pub(super) fn refresh(
        &self,
        old: Option<&AgentNames>,
        authority: &AgentAuthority,
    ) -> Option<(AgentNames, Vec<u64>)> {
        let mut changed = FxHashSet::default();
        let mut resolved_count = 0;
        for (parent, child, ids) in self.routes() {
            #[cfg(feature = "probe")]
            count_work(0, 1);
            let title = authority.title(parent, child);
            resolved_count += usize::from(title.is_some());
            if title != old.and_then(|names| names.title(parent, child)) {
                changed.extend(ids.iter().copied());
            }
        }
        if changed.is_empty() && resolved_count == old.map_or(0, AgentNames::len) {
            return None;
        }
        let mut names = AgentNames::default();
        for (parent, child, _) in self.routes() {
            if let Some(title) = authority.title(parent, child) {
                names.insert(parent, child, title);
            }
        }
        #[cfg(feature = "probe")]
        {
            count_work(1, changed.len() as u64);
            count_work(2, 1);
        }
        Some((names, changed.into_iter().collect()))
    }
}

#[cfg(feature = "probe")]
thread_local! {
    static NAME_WORK: std::cell::Cell<[u64; 3]> = const { std::cell::Cell::new([0; 3]) };
}

#[cfg(feature = "probe")]
pub(super) fn count_work(kind: usize, count: u64) {
    NAME_WORK.with(|work| {
        let mut counts = work.get();
        counts[kind] += count;
        work.set(counts);
    });
}

/// Key comparisons, row invalidations and reader-state publications made
/// by agent-label refresh on this thread. Separate from `FeedList` reads.
#[cfg(feature = "probe")]
pub fn agent_name_work_here() -> [u64; 3] {
    NAME_WORK.with(std::cell::Cell::get)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn equivalent_authority_releases_the_previous_snapshot() {
        let mut dir = ev_live::Directory::new();
        let snapshot = dir.snapshot();
        let weak = Arc::downgrade(&snapshot);
        let first = AgentAuthority::update(None, snapshot, std::iter::empty).unwrap();
        let next = AgentAuthority::update(Some(&first), dir.snapshot(), std::iter::empty).unwrap();
        assert!(Arc::ptr_eq(&first.revision, &next.revision));
        drop(first);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn loaded_name_authority_uses_exact_parent_and_expires_when_absent() {
        let parent = SessionKey::new("alpha", "parent");
        let other = SessionKey::new("beta", "parent");
        let child = SessionKey::new("alpha", "child");
        let directory = Arc::new(DirectorySnap::empty());
        let authority = AgentAuthority::update(None, Arc::clone(&directory), || {
            std::iter::once((&child, &parent, "loaded"))
        })
        .unwrap();
        assert_eq!(
            authority.title(&parent, &child).map(AsRef::as_ref),
            Some("loaded")
        );
        assert!(authority.title(&other, &child).is_none());
        assert!(
            AgentAuthority::update(Some(&authority), Arc::clone(&directory), || {
                std::iter::once((&child, &parent, "loaded"))
            })
            .is_none()
        );
        let replacement = AgentAuthority::update(Some(&authority), Arc::clone(&directory), || {
            std::iter::once((&child, &other, "replacement"))
        })
        .unwrap();
        assert!(replacement.title(&parent, &child).is_none());
        assert_eq!(
            replacement.title(&other, &child).map(AsRef::as_ref),
            Some("replacement")
        );
        let absent =
            AgentAuthority::update(Some(&replacement), directory, std::iter::empty).unwrap();
        assert!(absent.title(&other, &child).is_none());
    }
}
