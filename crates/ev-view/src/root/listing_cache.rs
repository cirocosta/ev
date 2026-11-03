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
    at: rustc_hash::FxHashMap<u64, (usize, usize)>,
    pub(super) orders: Orders,
}

impl ListedAt {
    /// Where the session `key` may be: `None` when it is not listed.
    pub(super) fn of(
        &mut self,
        changes: u64,
        machines: &[MachineSessions],
        key: &Key,
    ) -> Option<(usize, usize)> {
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
            .filter_map(|&(mi, si)| {
                let machine = machines.get(mi)?;
                Some((
                    machine.server.machine.as_str(),
                    machine.sessions.as_deref().ok()?.get(si)?,
                ))
            })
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

fn key_hash(machine: &str, id: &str) -> u64 {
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
