//! The text of a session's status: the title, the machine and model, how
//! the follow stands (connecting, replaying with a count,
//! live, lost with the reason, closed), and what waits for the reader (an
//! approval or a question).
//!
//! The text is rebuilt only when something it shows changed, which a
//! fingerprint of the snapshot's displayed facts decides; a stream of
//! events in a live session changes none of them, so a steady frame
//! formats nothing.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ev_live::{SessionKey, SessionSnap, Status};
use rustc_hash::FxHasher;

use super::{snapshot_dot, thousands};
use crate::feed::short;

/// The cached text of the status line.
#[derive(Default)]
pub struct Header {
    fingerprint: Option<u64>,
    title: String,
    meta: String,
    state: String,
    pending: String,
    dot: u8,
}

fn address<T: ?Sized>(arc: &Arc<T>) -> usize {
    Arc::as_ptr(arc).cast::<()>() as usize
}

/// A number that differs whenever any displayed fact does.
fn fingerprint(snap: &SessionSnap) -> u64 {
    let mut h = FxHasher::default();
    address(&snap.title).hash(&mut h);
    address(&snap.model).hash(&mut h);
    address(&snap.effort).hash(&mut h);
    match &snap.status {
        Status::Connecting => 0u8.hash(&mut h),
        // the count is on screen while the history arrives
        Status::Replaying => (1u8, snap.events).hash(&mut h),
        Status::Live => 2u8.hash(&mut h),
        Status::Lost(why) => (3u8, address(why)).hash(&mut h),
        Status::Missing => 4u8.hash(&mut h),
    }
    snap.closed.hash(&mut h);
    snap.running.hash(&mut h);
    snap.controller.ours.hash(&mut h);
    snap.approval.as_ref().map(address).hash(&mut h);
    snap.question.as_ref().map(address).hash(&mut h);
    h.finish()
}

impl Header {
    /// Rebuilds the text for `snap` when a displayed fact changed; returns
    /// whether it did.
    pub fn update(&mut self, key: &SessionKey, snap: &SessionSnap) -> bool {
        let print = fingerprint(snap);
        // another session with the same facts still needs its own words
        let print = {
            let mut h = FxHasher::default();
            print.hash(&mut h);
            key.id.hash(&mut h);
            h.finish()
        };
        if self.fingerprint == Some(print) {
            return false;
        }
        self.fingerprint = Some(print);
        self.title.clear();
        if snap.title.is_empty() {
            self.title.push_str("Session ");
            self.title.push_str(short(&key.id));
        } else {
            self.title.push_str(&snap.title);
        }
        self.meta.clear();
        self.meta.push_str(&key.machine);
        for part in [&snap.model, &snap.effort] {
            if !part.is_empty() {
                self.meta.push_str("  \u{b7}  ");
                self.meta.push_str(part);
            }
        }
        self.state.clear();
        match &snap.status {
            Status::Connecting => self.state.push_str("Connecting\u{2026}"),
            Status::Replaying => {
                let mut count = String::new();
                thousands(snap.events, &mut count);
                self.state.push_str("Replaying ");
                self.state.push_str(&count);
                self.state.push_str(" events");
            }
            Status::Live if snap.closed => self.state.push_str("Closed"),
            Status::Live if snap.running => self.state.push_str("Live \u{b7} working"),
            Status::Live => self.state.push_str("Live"),
            Status::Lost(why) => {
                self.state.push_str("Lost: ");
                self.state.push_str(why);
            }
            Status::Missing => self.state.push_str("Not found"),
        }
        self.pending.clear();
        if let Some(approval) = &snap.approval {
            self.pending.push_str("Approval waits: ");
            self.pending.push_str(&approval.tool);
        } else if let Some(question) = &snap.question {
            self.pending.push_str("Question waits");
            if let Some(first) = question.questions.first() {
                self.pending.push_str(": ");
                self.pending.push_str(&first.question);
            }
        }
        self.dot = snapshot_dot(snap);
        true
    }

    /// The title as shown.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The state as shown.
    pub fn state(&self) -> &str {
        &self.state
    }

    /// What waits for the reader; empty when nothing does.
    pub fn pending(&self) -> &str {
        &self.pending
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_text_follows_the_snapshot_and_only_changes_when_it_must() {
        let key = SessionKey::new("alpha", "0123456789abcdef");
        let mut snap = SessionSnap::connecting(Arc::clone(&key.id));
        let mut header = Header::default();
        assert!(header.update(&key, &snap));
        assert_eq!(header.state(), "Connecting\u{2026}");
        assert_eq!(header.title(), "Session 01234567");
        assert!(!header.update(&key, &snap), "nothing changed");

        snap.status = Status::Replaying;
        snap.events = 12_345;
        assert!(header.update(&key, &snap));
        assert_eq!(header.state(), "Replaying 12,345 events");
        snap.events = 12_346;
        assert!(header.update(&key, &snap), "the count is shown");

        snap.status = Status::Live;
        assert!(header.update(&key, &snap));
        assert_eq!(header.state(), "Live");
        snap.events += 100;
        snap.seq += 100;
        assert!(
            !header.update(&key, &snap),
            "events do not change a live line"
        );

        snap.status = Status::Lost("socket closed".into());
        assert!(header.update(&key, &snap));
        assert_eq!(header.state(), "Lost: socket closed");
    }
}
