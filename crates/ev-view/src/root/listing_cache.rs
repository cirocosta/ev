//! What the window derives from the session listing and keeps until the
//! listing changes: where sessions sit, their orders and their titles.

use std::collections::HashMap;
use std::rc::Rc;

use super::listing::{self, Entry};
use super::{Key, sidebar};
use crate::feed::MachineSessions;

/// Whether `update` lists what `machines` do, as most listings of idle
/// machines do. The feed hands an unchanged answer over as the same
/// allocation, which settles it at once; else comparing costs a few
/// milliseconds over tens of thousands of sessions, where taking a
/// listing costs tens. A session edited here was copied first, so the
/// server's answer replaces the edit.
pub(super) fn relisted(machines: &[MachineSessions], update: &[MachineSessions]) -> bool {
    machines.len() == update.len()
        && machines.iter().zip(update).all(|(m, u)| {
            m.server.machine == u.server.machine
                && m.server.client.endpoint() == u.server.client.endpoint()
                && m.server.local == u.server.local
                && m.server.host == u.server.host
                && m.server.build == u.server.build
                && m.stale == u.stale
                && m.work_projects == u.work_projects
                && match (&m.sessions, &u.sessions) {
                    (Ok(a), Ok(b)) => std::sync::Arc::ptr_eq(a, b) || a == b,
                    (a, b) => a == b,
                }
        })
}

/// Every listed session's machine and place by a hash of its key, and
/// the listing it was built from; and the sessions' orders, kept for
/// the same listing.
#[derive(Default)]
pub(super) struct ListedAt {
    built: Option<u64>,
    at: rustc_hash::FxHashMap<u64, sidebar::At>,
    pub(super) orders: Orders,
    projects_built: Option<ProjectRevision>,
    project_fingerprint: Option<u64>,
    duplicate_projects: bool,
    projects: Rc<ProjectAssociations>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProjectRevision {
    listing: u64,
    ordering: Option<ProjectOrder>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProjectOrder {
    seen: u64,
    activity: (bool, u64),
}

impl ListedAt {
    pub(super) fn projects(
        &mut self,
        changes: u64,
        machines: &[MachineSessions],
        activity: &super::activity::Activity,
        seen: &crate::attention::Seen,
    ) -> Rc<ProjectAssociations> {
        let ordering = || ProjectOrder {
            seen: seen.generation(),
            activity: activity.generation(),
        };
        let listing = ProjectRevision {
            listing: listing_hash(changes, machines),
            ordering: self.duplicate_projects.then(ordering),
        };
        if self.projects_built != Some(listing) {
            let entries = self.orders.of(changes, machines, true);
            let fingerprint = project_fingerprint(&entries);
            if self.project_fingerprint == Some(fingerprint) {
                self.projects_built = Some(listing);
                return self.projects.clone();
            }
            let mut unique = rustc_hash::FxHashSet::default();
            self.duplicate_projects = entries
                .iter()
                .any(|(m, s)| !unique.insert((*m, s.id.as_str())));
            self.projects = Rc::new(if self.duplicate_projects {
                // only conflicting copies make project ownership depend
                // on attention or the reader's held activity order.
                unique.clear();
                let canonical: Vec<_> = activity
                    .ordering(&entries, Some(seen))
                    .into_iter()
                    .filter(|(m, s)| unique.insert((*m, s.id.as_str())))
                    .collect();
                let ownership = super::session_list::ownership_entries(&entries, &canonical);
                ProjectAssociations::new(&ownership)
            } else {
                ProjectAssociations::new(&entries)
            });
            self.projects_built = Some(ProjectRevision {
                ordering: self.duplicate_projects.then(ordering),
                ..listing
            });
            self.project_fingerprint = (!self.duplicate_projects).then_some(fingerprint);
        }
        self.projects.clone()
    }

    /// Where the session `key` may be: `None` when it is not listed.
    pub(super) fn of(
        &mut self,
        changes: u64,
        machines: &[MachineSessions],
        key: &Key,
    ) -> Option<sidebar::At> {
        let listing = listing_hash(changes, machines);
        if self.built != Some(listing) {
            self.at.clear();
            for (mi, m) in machines.iter().enumerate() {
                for (si, s) in m.sessions.as_deref().into_iter().flatten().enumerate() {
                    // the first listed copy answers, as a scan finds it.
                    self.at
                        .entry(key_hash(&m.server.machine, &s.id))
                        .or_insert((mi, si));
                }
            }
            self.built = Some(listing);
        }
        self.at.get(&key_hash(&key.0, &key.1)).copied()
    }
}

/// Status and updated order do not change ownership. Fingerprint only
/// project inputs in created order, as in the ancestry cache's traits.
/// Conflicting copies cannot reuse this: attention chooses their owner.
fn project_fingerprint(entries: &[Entry]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = rustc_hash::FxHasher::default();
    entries.len().hash(&mut hash);
    for &(machine, s) in entries {
        (
            machine,
            &s.id,
            listing::project_id(s),
            s.parent.as_ref().map(|p| (&p.session, &p.machine)),
        )
            .hash(&mut hash);
    }
    hash.finish()
}

/// Project keys derived from the full listing, shared with the machine
/// page. Only distinct associations allocate a formatted key.
#[derive(Default)]
pub(crate) struct ProjectAssociations {
    by_session: rustc_hash::FxHashMap<u64, Rc<str>>,
}

impl ProjectAssociations {
    fn new(entries: &[Entry]) -> Self {
        let roots = super::ancestry::Shape::roots_of(entries);
        let mut projects = rustc_hash::FxHashMap::default();
        let by_session = entries
            .iter()
            .zip(roots)
            .map(|(&(machine, s), root)| {
                let root = entries[root].1;
                let key = projects
                    .entry(listing::project_id(root))
                    .or_insert_with(|| Rc::<str>::from(listing::project_key(root).as_ref()));
                (key_hash(machine, &s.id), Rc::clone(key))
            })
            .collect();
        Self { by_session }
    }

    pub(crate) fn key(&self, (machine, s): Entry) -> Option<&Rc<str>> {
        self.by_session.get(&key_hash(machine, &s.id))
    }
}

/// Which listing `machines` is: its changes in place, and where each
/// machine's sessions live.
#[inline]
fn listing_hash(changes: u64, machines: &[MachineSessions]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut listing = rustc_hash::FxHasher::default();
    changes.hash(&mut listing);
    for m in machines {
        let sessions = m
            .sessions
            .as_deref()
            .map(|s| (s.as_ptr() as usize, s.len()));
        sessions.ok().hash(&mut listing);
    }
    listing.finish()
}

/// Every listed session's address, in the order of [`listing::entries`]
/// and of [`listing::sort_created`], sorted once per listing: each
/// session opened and each sidebar built needs them, and sorting tens of
/// thousands of sessions each time costs most of a frame.
#[derive(Default)]
pub(super) struct Orders {
    built: Option<u64>,
    updated: Vec<sidebar::At>,
    created: Vec<sidebar::At>,
}

impl Orders {
    /// The sessions of `machines`, the listing `changes` names, newest
    /// update first as [`listing::entries`] orders them, or newest created
    /// first as the sidebar shows them.
    pub(super) fn of<'a>(
        &mut self,
        changes: u64,
        machines: &'a [MachineSessions],
        created: bool,
    ) -> Vec<Entry<'a>> {
        match self.build(changes, machines) {
            Some((updated, created_first)) => {
                if created {
                    created_first
                } else {
                    updated
                }
            }
            None => self.placed(machines, created),
        }
    }

    /// Both orders of the sessions of `machines`: newest update first,
    /// then newest created first.
    pub(super) fn both<'a>(
        &mut self,
        changes: u64,
        machines: &'a [MachineSessions],
    ) -> (Vec<Entry<'a>>, Vec<Entry<'a>>) {
        self.build(changes, machines)
            .unwrap_or_else(|| (self.placed(machines, false), self.placed(machines, true)))
    }

    /// The sessions at the addresses of an order, which the listing
    /// they were taken from still holds.
    fn placed<'a>(&self, machines: &'a [MachineSessions], created: bool) -> Vec<Entry<'a>> {
        let addresses = if created {
            &self.created
        } else {
            &self.updated
        };
        addresses
            .iter()
            .filter_map(|&at| listing::entry_at(machines, at))
            .collect()
    }

    /// Sorts a listing these are not of yet, and gives the orders it
    /// sorted.
    fn build<'a>(
        &mut self,
        changes: u64,
        machines: &'a [MachineSessions],
    ) -> Option<(Vec<Entry<'a>>, Vec<Entry<'a>>)> {
        let listing = listing_hash(changes, machines);
        if self.built == Some(listing) {
            return None;
        }
        let updated = listing::entries(machines);
        // stable, from the order of entries, as sort_created sorts them.
        let mut created = updated.clone();
        listing::sort_created(&mut created);
        // positions belong to this listing revision; retain machine identity
        // even when two machines share the same session allocation.
        let located = sidebar::locate(machines);
        let address = |&entry: &Entry| located.of(entry);
        self.updated.clear();
        self.updated.extend(updated.iter().map(address));
        self.created.clear();
        self.created.extend(created.iter().map(address));
        self.built = Some(listing);
        Some((updated, created))
    }
}

pub(super) fn key_hash(machine: &str, id: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = rustc_hash::FxHasher::default();
    (machine, id).hash(&mut hash);
    hash.finish()
}

/// The listed sessions' titles by id, and a hash of the ids and titles
/// they were built from.
#[derive(Default)]
pub(super) struct Titles {
    pub(super) hash: u64,
    pub(super) by_id: Option<Rc<HashMap<String, String>>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::attention::Seen;
    use crate::root::{ancestry::Forest, fixture};

    fn session(id: &str, project: &str, parent: Option<&str>) -> ev_client::SessionInfo {
        serde_json::from_value(serde_json::json!({
            "id": id, "cwd":"/work", "project_id": project, "status": "idle", "updated": fixture::at(1),
            "parent": parent.map(|id| serde_json::json!({"session":id,"machine":"legacy","call":"c"})),
        })).unwrap()
    }

    #[test]
    fn project_roots_keep_forest_rules_for_missing_ambiguous_and_cyclic_parents() {
        let sessions = vec![
            session("a", "root", None),
            session("b", "", Some("a")),
            session("c", "ignored", Some("b")),
            session("orphan", "own", Some("missing")),
            session("same", "local", None),
            session("same", "remote", None),
            session("local-child", "", Some("same")),
            session("ambiguous", "own", Some("same")),
            session("cycle-a", "cycle-root", Some("cycle-b")),
            session("cycle-b", "ignored", Some("cycle-a")),
        ]
        .into_boxed_slice();
        let machines = [
            "mac", "mac", "xps", "xps", "mac", "xps", "mac", "third", "mac", "xps",
        ];
        let entries: Vec<_> = machines.into_iter().zip(sessions.iter()).collect();
        for entries in [entries.clone(), entries.into_iter().rev().collect()] {
            let resolved = ProjectAssociations::new(&entries);
            let forest = Forest::new(&entries, &Seen::new(fixture::at(10))).unwrap();
            for &entry in &entries {
                let (root, _) = forest.top(forest.find(entry).unwrap());
                assert_eq!(
                    resolved.key(entry).unwrap().as_ref(),
                    listing::project_key(root.1)
                );
            }
            let key = |id| {
                let &entry = entries.iter().find(|(_, s)| s.id == id).unwrap();
                resolved.key(entry).unwrap().to_string()
            };
            assert_eq!(key("c"), "\0project:root");
            assert_eq!(key("orphan"), "\0project:own");
            assert_eq!(key("local-child"), "\0project:local");
            assert_eq!(key("ambiguous"), "\0project:own");
            assert_eq!(key("cycle-b"), "\0project:cycle-root");
        }
    }

    #[test]
    fn project_cache_refreshes_moves_and_reallocations_and_keeps_old_snapshots() {
        let mut machines = fixture::listing(
            [
                session("root", "first", None),
                session("child", "", Some("root")),
            ]
            .into_iter(),
        );
        let mut cache = ListedAt::default();
        let activity = super::super::activity::Activity::default();
        let seen = Seen::new(fixture::at(10));
        let first = cache.projects(0, &machines, &activity, &seen);
        assert!(Rc::ptr_eq(
            &first,
            &cache.projects(0, &machines, &activity, &seen)
        ));
        let entries = listing::entries(&machines);
        assert!(Rc::ptr_eq(
            first.key(entries[0]).unwrap(),
            first.key(entries[1]).unwrap()
        ));
        let root = &mut machines[0].sessions_mut().unwrap()[0];
        root.status = "running".into();
        root.updated = fixture::at(20);
        let updated = cache.projects(1, &machines, &activity, &seen);
        assert!(Rc::ptr_eq(&first, &updated));
        machines[0].sessions_mut().unwrap()[0].project_id = Some("moved".into());
        let moved = cache.projects(2, &machines, &activity, &seen);
        let entry = listing::all(&machines)
            .find(|(_, s)| s.id == "child")
            .unwrap();
        assert_eq!(first.key(entry).unwrap().as_ref(), "\0project:first");
        assert_eq!(moved.key(entry).unwrap().as_ref(), "\0project:moved");
        machines[0].sessions = Ok(machines[0]
            .sessions
            .as_ref()
            .unwrap()
            .as_ref()
            .clone()
            .into());
        let copied = cache.projects(2, &machines, &activity, &seen);
        assert!(Rc::ptr_eq(&moved, &copied));
        let entry = listing::all(&machines)
            .find(|(_, s)| s.id == "child")
            .unwrap();
        assert_eq!(copied.key(entry).unwrap().as_ref(), "\0project:moved");
        machines[0].sessions_mut().unwrap().reverse();
        assert!(Rc::ptr_eq(
            &copied,
            &cache.projects(3, &machines, &activity, &seen)
        ));
        let child = machines[0]
            .sessions_mut()
            .unwrap()
            .iter_mut()
            .find(|s| s.id == "child")
            .unwrap();
        child.parent = None;
        let detached = cache.projects(4, &machines, &activity, &seen);
        let entry = listing::all(&machines)
            .find(|(_, s)| s.id == "child")
            .unwrap();
        assert_eq!(detached.key(entry).unwrap().as_ref(), listing::GENERAL_KEY);
        assert_eq!(copied.key(entry).unwrap().as_ref(), "\0project:moved");
        machines[0].server.machine = "renamed".into();
        machines[0].sessions_mut().unwrap()[0].id = "renamed-child".into();
        let renamed = cache.projects(5, &machines, &activity, &seen);
        for entry in listing::all(&machines) {
            assert!(renamed.key(entry).is_some());
        }
        machines[0]
            .sessions_mut()
            .unwrap()
            .push(session("added", "new", None));
        let added = cache.projects(6, &machines, &activity, &seen);
        let entry = listing::all(&machines)
            .find(|(_, s)| s.id == "added")
            .unwrap();
        assert_eq!(added.key(entry).unwrap().as_ref(), "\0project:new");
        machines[0].sessions_mut().unwrap().pop();
        let removed = cache.projects(7, &machines, &activity, &seen);
        assert!(!Rc::ptr_eq(&added, &removed));
    }
}

#[cfg(test)]
mod duplicate_tests {
    use super::*;
    use crate::{
        attention::Seen,
        root::{activity::Activity, fixture},
    };

    #[test]
    fn project_cache_uses_activity_canonical_records_after_seen_held_and_running_changes() {
        let mut root = fixture::session(5);
        root.id = "same".into();
        root.project_id = Some("first".into());
        let mut other = fixture::session(7);
        other.id = "same".into();
        other.created = Some(fixture::at(1));
        other.parent = Some(ev_protocol::Parent {
            session: "parent".into(),
            call: "c".into(),
            machine: String::new(),
        });
        let mut parent = fixture::session(8);
        parent.id = "parent".into();
        parent.project_id = Some("second".into());
        parent.ended = None;
        let mut leaf = fixture::session(10);
        leaf.id = "leaf".into();
        leaf.parent = Some(ev_protocol::Parent {
            session: "same".into(),
            call: "d".into(),
            machine: String::new(),
        });
        let mut machines = fixture::listing([root.clone(), other, parent, leaf].into_iter());
        let mut activity = Activity::default();
        let mut seen = Seen::new(fixture::at(150));
        let mut cache = ListedAt::default();
        let assert_project = |cache: &mut ListedAt,
                              revision,
                              machines: &[MachineSessions],
                              activity: &Activity,
                              seen: &Seen,
                              expected: &str| {
            let projects = cache.projects(revision, machines, activity, seen);
            let entries = listing::entries(machines);
            let leaf = entries
                .iter()
                .copied()
                .find(|(_, s)| s.id == "leaf")
                .unwrap();
            assert_eq!(projects.key(leaf).unwrap().as_ref(), expected);
        };
        assert_project(
            &mut cache,
            0,
            &machines,
            &activity,
            &seen,
            "\0project:first",
        );
        let entries = cache.orders.of(0, &machines, true);
        activity.ordered(&entries, Some(&seen));
        activity.held = true;
        assert_project(
            &mut cache,
            0,
            &machines,
            &activity,
            &seen,
            "\0project:second",
        );
        activity.held = false;
        assert!(seen.mark("mac", &root));
        assert_project(
            &mut cache,
            0,
            &machines,
            &activity,
            &seen,
            "\0project:second",
        );
        seen = Seen::new(fixture::at(150));
        assert_project(
            &mut cache,
            0,
            &machines,
            &activity,
            &seen,
            "\0project:first",
        );
        machines[0].sessions_mut().unwrap()[1].status = "running".into();
        assert_project(
            &mut cache,
            1,
            &machines,
            &activity,
            &seen,
            "\0project:second",
        );
    }
}
