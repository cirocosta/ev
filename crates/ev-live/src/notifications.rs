//! The notifications the servers raise, as one shared snapshot.
//!
//! Contract: a server creates its notifications and keeps their read
//! state; this module only follows them. A follow per machine sends what
//! the server streams (a snapshot on each connection, then upserts and
//! removals) to one task, which folds it into a [`Notifications`] and
//! publishes it. The snapshot holds the *unread* notifications, newest
//! first, because that is all the notification center lists, and counts
//! the unread ones that are not quiet, which is what the bell shows. A
//! notification that is read leaves the snapshot when the server says it
//! is read: nothing here marks one read before the server does.
//!
//! The entries sit in a persistent [`Tree`], so a snapshot shares every
//! node an edit did not touch, and an upsert or a removal costs O(log n)
//! (the task keeps, for every notification it has seen, the three facts
//! it needs to find the entry again: when it was updated, whether it is
//! unread, whether it is quiet). A connection's snapshot replaces that
//! machine's entries and costs O(n log n).
//!
//! The task starts with the first watch, so a hub that nobody asks for
//! notifications runs no task for them.

use std::cmp::Ordering;
use std::sync::Arc;

use ev_client::{Notification, NotifySignal};
use ev_protocol::Time;
use rustc_hash::FxHashMap;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio_util::sync::CancellationToken;

use crate::slot::Slot;
use crate::source::Source;
use crate::tree::Tree;

/// One notification and the machine whose server raised it.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub machine: Arc<str>,
    pub notification: Notification,
}

/// The unread notifications of every followed machine, newest first
/// (ties by machine, then id), as published.
#[derive(Clone, Default)]
pub struct Notifications {
    entries: Tree<Arc<Entry>>,
    unread: usize,
}

impl Notifications {
    /// How many unread notifications are not quiet: the bell's count.
    pub fn unread(&self) -> usize {
        self.unread
    }

    /// How many entries the center lists, quiet ones included.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the center lists nothing.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entry at `index`, newest first, in O(log n).
    pub fn get(&self, index: usize) -> Option<&Arc<Entry>> {
        self.entries.get(index)
    }

    /// The entries, newest first. It allocates nothing.
    pub fn iter(&self) -> impl Iterator<Item = &Arc<Entry>> {
        self.entries.iter()
    }

    /// How many leading entries were updated at `cut` or later, in
    /// O(log n): the center's "Today" section is this many entries when
    /// `cut` is the start of the day.
    pub fn since(&self, cut: Time) -> usize {
        self.entries
            .partition_point(|entry| entry.notification.updated >= cut)
    }

    /// The version of the entries' identity: two snapshots that share it
    /// were not rebuilt from scratch.
    pub fn epoch(&self) -> u64 {
        self.entries.epoch()
    }
}

/// What the task of the notifications is told.
pub(crate) enum Msg {
    /// What a machine's server streamed, and the token of the watch that
    /// follows it.
    Signal(Arc<str>, NotifySignal, CancellationToken),
    /// The machine is not followed any more: its entries go.
    Gone(Arc<str>),
}

/// What the task keeps of each notification it has seen, to find its
/// entry again.
#[derive(Clone, Copy)]
struct Meta {
    updated: Time,
    unread: bool,
    quiet: bool,
}

/// The order of the entries: newest first, then machine, then id.
fn order(a: (&Time, &str, &str), b: (&Time, &str, &str)) -> Ordering {
    b.0.cmp(a.0)
        .then_with(|| a.1.cmp(b.1))
        .then_with(|| a.2.cmp(b.2))
}

fn key(entry: &Entry) -> (&Time, &str, &str) {
    (
        &entry.notification.updated,
        &entry.machine,
        &entry.notification.id,
    )
}

/// The folding of what servers stream into the snapshot.
#[derive(Default)]
pub(crate) struct State {
    meta: FxHashMap<Arc<str>, FxHashMap<String, Meta>>,
    current: Notifications,
}

impl State {
    pub(crate) fn snapshot(&self) -> Notifications {
        self.current.clone()
    }

    /// The index of the entry of `(machine, id)` that was updated at
    /// `updated`, or where it would go.
    fn position(&self, updated: &Time, machine: &str, id: &str) -> usize {
        let probe = (updated, machine, id);
        self.current
            .entries
            .partition_point(|entry| order(key(entry), probe) == Ordering::Less)
    }

    pub(crate) fn apply(&mut self, message: Msg) {
        match message {
            // sent as its watch stopped: `Gone` may be folded already
            Msg::Signal(_, _, watch) if watch.is_cancelled() => {}
            Msg::Signal(machine, signal, _) => match signal {
                NotifySignal::Snapshot(list) => self.replace(&machine, list),
                NotifySignal::Upsert(notification) => self.upsert(&machine, *notification),
                NotifySignal::Remove(id) => self.remove(&machine, &id),
                // the follow reconnects by itself; what the machine had
                // stays until its next snapshot
                NotifySignal::Lost(_) => {}
            },
            Msg::Gone(machine) => self.replace(&machine, Vec::new()),
        }
    }

    /// Takes the entry of `(machine, id)` out of the snapshot, if it has
    /// one, in O(log n).
    fn take_out(&mut self, machine: &str, id: &str) -> Option<Meta> {
        let old = *self.meta.get(machine)?.get(id)?;
        if old.unread {
            let at = self.position(&old.updated, machine, id);
            self.current.entries.splice(at..at + 1, std::iter::empty());
            self.current.unread -= usize::from(!old.quiet);
        }
        Some(old)
    }

    fn upsert(&mut self, machine: &Arc<str>, notification: Notification) {
        self.take_out(machine, &notification.id);
        let meta = Meta {
            updated: notification.updated,
            unread: !notification.read,
            quiet: notification.quiet(),
        };
        self.meta
            .entry(Arc::clone(machine))
            .or_default()
            .insert(notification.id.clone(), meta);
        if meta.unread {
            let at = self.position(&meta.updated, machine, &notification.id);
            let entry = Arc::new(Entry {
                machine: Arc::clone(machine),
                notification,
            });
            self.current.entries.splice(at..at, [entry]);
            self.current.unread += usize::from(!meta.quiet);
        }
    }

    fn remove(&mut self, machine: &str, id: &str) {
        if self.take_out(machine, id).is_some()
            && let Some(known) = self.meta.get_mut(machine)
        {
            known.remove(id);
        }
    }

    /// A connection's snapshot: it replaces what the machine had.
    fn replace(&mut self, machine: &Arc<str>, list: Vec<Notification>) {
        let mut kept: Vec<Arc<Entry>> = self
            .current
            .entries
            .iter()
            .filter(|entry| entry.machine != *machine)
            .cloned()
            .collect();
        let known = self.meta.entry(Arc::clone(machine)).or_default();
        known.clear();
        for notification in list {
            let meta = Meta {
                updated: notification.updated,
                unread: !notification.read,
                quiet: notification.quiet(),
            };
            known.insert(notification.id.clone(), meta);
            if meta.unread {
                kept.push(Arc::new(Entry {
                    machine: Arc::clone(machine),
                    notification,
                }));
            }
        }
        if known.is_empty() {
            self.meta.remove(machine);
        }
        kept.sort_by(|a, b| order(key(a), key(b)));
        self.current = Notifications {
            unread: kept.iter().filter(|e| !e.notification.quiet()).count(),
            entries: kept.into_iter().collect(),
        };
    }
}

/// The task that folds what the follows send and publishes the result,
/// until the hub stops. Messages that wait are folded together and
/// published once.
pub(crate) async fn run(
    mut messages: UnboundedReceiver<Msg>,
    slot: Slot<Notifications>,
    cancel: CancellationToken,
) {
    let mut state = State::default();
    loop {
        let first = tokio::select! {
            () = cancel.cancelled() => return,
            message = messages.recv() => match message {
                Some(message) => message,
                None => return,
            },
        };
        state.apply(first);
        while let Ok(more) = messages.try_recv() {
            state.apply(more);
        }
        slot.publish(Arc::new(state.snapshot()));
    }
}

/// The follow of one machine's notifications: it connects, sends what
/// the server streams, and connects again after a delay that doubles
/// from half a second to half a minute and starts over once something
/// arrives. It ends with `cancel`.
pub(crate) async fn follow(
    source: Arc<dyn Source>,
    machine: Arc<str>,
    messages: UnboundedSender<Msg>,
    cancel: CancellationToken,
) {
    let mut delay = crate::hub::WATCH_BACKOFF.0;
    loop {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let stream = source.watch_notifications(Arc::clone(&machine), tx);
        tokio::pin!(stream);
        let mut delivered = false;
        let mut deliver = |signal: NotifySignal| {
            delivered = true;
            let _ = messages.send(Msg::Signal(Arc::clone(&machine), signal, cancel.clone()));
        };
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                signal = rx.recv() => {
                    if let Some(signal) = signal {
                        deliver(signal);
                    } else {
                        let _ = (&mut stream).await;
                        break;
                    }
                }
                _ = &mut stream => break,
            }
        }
        // what the stream sent before it ended is still in the channel
        while let Ok(signal) = rx.try_recv() {
            deliver(signal);
        }
        if delivered {
            delay = crate::hub::WATCH_BACKOFF.0;
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = tokio::time::sleep(delay) => {}
        }
        delay = (delay * 2).min(crate::hub::WATCH_BACKOFF.1);
    }
}

#[cfg(test)]
mod tests;
