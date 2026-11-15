//! What the reader has seen, as the sidebar reads it: an index by session
//! of the millisecond each was last looked at, and the millisecond the
//! record began. A session whose last turn ended after both has "a new
//! result" (`record::seen::Seen::unread` states the rule in dates).
//!
//! The directory's summary carries when the session last changed
//! (`updated_ms`) and not when its last turn ended, so an idle session's
//! update time stands for the end of its last turn: a rename or a mark by
//! another client reads as a new result too. The summary has no `ended`
//! (time and status); with it, this index reads it, and a failed last
//! turn becomes a mark of its own.

use std::sync::Arc;

use ev_live::SessionKey;
use rustc_hash::FxHashMap;

use crate::record::Seen;

/// When the reader last saw each session.
#[derive(Clone, Debug, Default)]
pub struct SeenIndex {
    since_ms: i64,
    last: FxHashMap<SessionKey, i64>,
}

impl SeenIndex {
    /// The index of a record.
    pub fn new(seen: &Seen) -> Self {
        let mut last = FxHashMap::default();
        for (name, time) in seen.entries() {
            if let Some((machine, id)) = name.rsplit_once('/') {
                last.insert(SessionKey::new(machine, id), time.timestamp_millis());
            }
        }
        Self {
            since_ms: seen.since().timestamp_millis(),
            last,
        }
    }

    /// This index with `key` seen as of `ms`.
    #[must_use]
    pub fn with(&self, key: &SessionKey, ms: i64) -> Arc<Self> {
        let mut next = self.clone();
        let at = next.last.entry(key.clone()).or_insert(ms);
        *at = (*at).max(ms);
        Arc::new(next)
    }

    /// This index with the turn that last changed `key` at `updated_ms`
    /// unread again: the record's `forget`.
    #[must_use]
    pub fn unseen(&self, key: &SessionKey, updated_ms: i64) -> Arc<Self> {
        let mut next = self.clone();
        let before = updated_ms - 1_000;
        next.last.insert(key.clone(), before);
        next.since_ms = next.since_ms.min(before);
        Arc::new(next)
    }

    /// Whether the session has a result the reader has not seen: it
    /// last changed after the record began and after they last looked.
    pub fn unread(&self, key: &SessionKey, updated_ms: i64) -> bool {
        updated_ms > self.since_ms
            && updated_ms > self.last.get(key).copied().unwrap_or(self.since_ms)
    }

    /// When the reader last saw the session.
    pub fn last(&self, key: &SessionKey) -> Option<i64> {
        self.last.get(key).copied()
    }
}
