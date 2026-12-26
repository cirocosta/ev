//! Versioned dormant journal snapshots and their in-memory retention policy.
//!
//! A cold fold never takes the session reservation or invokes a projection
//! callback. A transcript reader may hold that reservation while it waits.

use super::{coordination_identity, inspect, summary};
use crate::catalog::FileKey;
use crate::journal::Journal;
use crate::{Manager, Result, SessionError, Value, lock, text};
use bytes::Bytes;
use ev_protocol::authority::AuthoritativeState;
use ev_protocol::coordination::CoordinationIdentity;
use ev_protocol::peer::PeerSummary;

/// What passive reads folded from unloaded journals, by session id, with
/// the journal stamp each came from: paging through an unloaded session
/// folds its journal once, not once a page. A changed journal has
/// another stamp and is folded again.
#[derive(Default)]
pub(crate) struct Passive {
    state: std::sync::Mutex<Folds>,
    landed: std::sync::Condvar,
}

pub(super) enum FoldLookup<'a> {
    Kept(std::sync::Arc<Folded>),
    Read(FoldFlight<'a>),
    Restat,
}

pub(super) struct FoldFlight<'a> {
    passive: &'a Passive,
    id: &'a str,
}

impl Drop for FoldFlight<'_> {
    fn drop(&mut self) {
        lock(&self.passive.state).flights.remove(self.id);
        self.passive.landed.notify_all();
    }
}
#[derive(Default)]
struct Folds {
    by_id: std::collections::HashMap<String, (FileKey, std::sync::Arc<Folded>)>,
    /// Ids in the order they were folded, oldest first.
    order: std::collections::VecDeque<String>,
    flights: std::collections::HashSet<String>,
    bytes: usize,
    /// Journals folded, for tests.
    count: u64,
}
/// One unloaded journal as a passive read sees it.
pub(crate) struct Folded {
    pub(super) summary: PeerSummary,
    pub(super) identity: CoordinationIdentity,
    pub(super) inspection: Value,
    pub(crate) incarnation: Option<String>,
    pub(crate) lines: Vec<Bytes>,
    pub(super) assistant_chat: Vec<u64>,
    pub(super) bytes: usize,
}
impl Folded {
    fn cache_charge(&self) -> usize {
        let lines = self.lines.capacity().saturating_mul(size_of::<Bytes>());
        let chat = self
            .assistant_chat
            .capacity()
            .saturating_mul(size_of::<u64>());
        // a near-limit journal can still be kept alone for paging.
        self.bytes
            .saturating_add(lines)
            .saturating_add(chat)
            .min(PASSIVE_BYTES)
    }
}

/// The estimated retention budget for passive reads; older folds go first.
/// A fold whose original byte estimate fits remains eligible even if its
/// line index makes it too large to share the cache.
pub(super) const PASSIVE_BYTES: usize = 66 << 20;
const _: () =
    assert!(PASSIVE_BYTES as u64 > crate::journal::MAX_LOG_BYTES + crate::journal::ENDING_HEADROOM);
impl Folds {
    fn get(&self, id: &str, stamp: FileKey) -> Option<std::sync::Arc<Folded>> {
        let (kept, folded) = self.by_id.get(id)?;
        (*kept == stamp).then(|| folded.clone())
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static PASSIVE_WAIT: std::cell::Cell<Option<std::sync::mpsc::Sender<()>>> = const { std::cell::Cell::new(None) };
}

impl Passive {
    pub(super) fn look<'a>(&'a self, id: &'a str, stamp: FileKey) -> FoldLookup<'a> {
        let mut folds = lock(&self.state);
        if let Some(kept) = folds.get(id, stamp) {
            return FoldLookup::Kept(kept);
        }
        if folds.flights.contains(id) {
            #[cfg(test)]
            if let Some(ready) = PASSIVE_WAIT.take() {
                let _ = ready.send(());
            }
            drop(
                self.landed
                    .wait_while(folds, |folds| folds.flights.contains(id)),
            );
            return FoldLookup::Restat;
        }
        folds.flights.insert(id.to_owned());
        FoldLookup::Read(FoldFlight { passive: self, id })
    }

    #[cfg(test)]
    pub(super) fn get(&self, id: &str, stamp: FileKey) -> Option<std::sync::Arc<Folded>> {
        lock(&self.state).get(id, stamp)
    }
    pub(super) fn insert(&self, id: &str, stamp: FileKey, folded: std::sync::Arc<Folded>) {
        let mut folds = lock(&self.state);
        folds.count += 1;
        if folded.bytes > PASSIVE_BYTES {
            return;
        }
        let charge = folded.cache_charge();
        if let Some((_, old)) = folds.by_id.remove(id) {
            folds.bytes -= old.cache_charge();
            folds.order.retain(|kept| kept != id);
        }
        while folds.bytes + charge > PASSIVE_BYTES
            && let Some(oldest) = folds.order.pop_front()
        {
            if let Some((_, old)) = folds.by_id.remove(&oldest) {
                folds.bytes -= old.cache_charge();
            }
        }
        folds.bytes += charge;
        folds.order.push_back(id.to_owned());
        folds.by_id.insert(id.to_owned(), (stamp, folded));
    }
    #[cfg(test)]
    pub(crate) fn folds(&self) -> u64 {
        lock(&self.state).count
    }
    #[cfg(test)]
    pub(crate) fn kept(&self) -> (usize, usize) {
        let folds = lock(&self.state);
        (folds.by_id.len(), folds.bytes)
    }
}

impl Manager {
    /// The journal of an unloaded session, folded once for each version of
    /// the file. A deleted session is not found.
    pub(crate) fn folded(&self, id: &str) -> Result<std::sync::Arc<Folded>> {
        let path = self.path(id);
        // the flight must not acquire a session reservation: a transcript
        // reader may already hold it while waiting for this fold.
        let (stamp, _flight) = loop {
            let metadata =
                std::fs::symlink_metadata(&path).map_err(|_| SessionError::not_found())?;
            if !metadata.is_file() {
                return Err(SessionError::not_found());
            }
            // sample before the fold, and again after any wait.
            let stamp = FileKey::of(&metadata);
            match self.passive.look(id, stamp) {
                FoldLookup::Kept(folded) => return Ok(folded),
                FoldLookup::Read(flight) => break (stamp, flight),
                FoldLookup::Restat => {}
            }
        };
        let mut lines = Vec::new();
        let mut state = AuthoritativeState::default();
        Journal::fold(&path, |text, line| {
            state.apply_text(text, &line)?;
            lines.push(line);
            Ok(())
        })?;
        // companions keep their journals outside the session directory.
        if text(&state.session, "id") != id || state.delete.is_some() {
            return Err(SessionError::not_found());
        }
        let identity = coordination_identity(&state);
        let identity_bytes = std::mem::size_of::<CoordinationIdentity>()
            + identity.address.session.len()
            + identity.machine.len()
            + identity.parent.as_ref().map_or(0, |parent| {
                parent.session.len() + parent.machine.len() + parent.call.len()
            });
        let inspection = inspect::durable(&state);
        let inspection_bytes = ev_provider::json_len(&inspection)
            .expect("inspection JSON serializes to a counting writer");
        let folded = std::sync::Arc::new(Folded {
            summary: summary(&state),
            identity,
            incarnation: state.session["incarnation"].as_str().map(str::to_owned),
            bytes: lines.iter().map(Bytes::len).sum::<usize>() + identity_bytes + inspection_bytes,
            inspection,
            lines,
            assistant_chat: state.assistant_chat,
        });
        self.passive.insert(id, stamp, folded.clone());
        Ok(folded)
    }
}
