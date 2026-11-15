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

use std::cell::Cell;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ev_live::SessionKey;
use rustc_hash::FxHasher;

use crate::record::Seen;

/// When the reader last saw each session.
#[derive(Clone, Debug, Default)]
pub struct SeenIndex {
    since_ms: i64,
    last: Trie,
}

impl SeenIndex {
    /// The index of a record.
    pub fn new(seen: &Seen) -> Self {
        let mut last = Trie::default();
        for (name, time) in seen.entries() {
            if let Some((machine, id)) = name.rsplit_once('/') {
                last.put(SessionKey::new(machine, id), |_| time.timestamp_millis());
            }
        }
        Self {
            since_ms: seen.since().timestamp_millis(),
            last,
        }
    }

    /// This index with `key` seen as of `ms`. The copy shares what it does
    /// not change: the work does not grow with the index (see [`Trie`]).
    #[must_use]
    pub fn with(&self, key: &SessionKey, ms: i64) -> Arc<Self> {
        let mut next = self.clone();
        next.last
            .put(key.clone(), |before| before.map_or(ms, |at| at.max(ms)));
        Arc::new(next)
    }

    /// This index with the turn that last changed `key` at `updated_ms`
    /// unread again: the record's `forget`.
    #[must_use]
    pub fn unseen(&self, key: &SessionKey, updated_ms: i64) -> Arc<Self> {
        let mut next = self.clone();
        let before = updated_ms - 1_000;
        next.last.put(key.clone(), |_| before);
        next.since_ms = next.since_ms.min(before);
        Arc::new(next)
    }

    /// Whether the session has a result the reader has not seen: it
    /// last changed after the record began and after they last looked.
    pub fn unread(&self, key: &SessionKey, updated_ms: i64) -> bool {
        updated_ms > self.since_ms && updated_ms > self.last.get(key).unwrap_or(self.since_ms)
    }

    /// When the reader last saw the session.
    pub fn last(&self, key: &SessionKey) -> Option<i64> {
        self.last.get(key)
    }
}

/// How many entries the copies of an index made on this thread, counting
/// the slots of the nodes they copied: what a mark costs, for tests.
#[doc(hidden)]
pub fn copied() -> usize {
    COPIED.with(Cell::get)
}

thread_local! {
    static COPIED: Cell<usize> = const { Cell::new(0) };
}

/// Slots of a node: six bits of the key's hash each.
const FAN: usize = 64;
/// Levels of nodes above the leaves: `FAN` to the third is 262,144
/// leaves, so that a leaf holds about one entry up to that many
/// sessions.
const DEPTH: u32 = 3;

/// A persistent map from session to millisecond: a copy that changes one
/// entry copies the path to its leaf (`DEPTH` nodes of `FAN` pointers and
/// one small leaf) and shares everything else, whatever the size. A
/// session was marked every two seconds by cloning a map of all of them.
#[derive(Clone, Default)]
struct Trie {
    root: Option<Arc<Node>>,
}

enum Node {
    Branch(Box<[Option<Arc<Node>>; FAN]>),
    Leaf(Vec<(SessionKey, i64)>),
}

impl Clone for Node {
    fn clone(&self) -> Self {
        match self {
            Self::Branch(kids) => {
                COPIED.with(|c| c.set(c.get() + FAN));
                Self::Branch(kids.clone())
            }
            Self::Leaf(entries) => {
                COPIED.with(|c| c.set(c.get() + entries.len()));
                Self::Leaf(entries.clone())
            }
        }
    }
}

impl std::fmt::Debug for Trie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Trie")
    }
}

/// The bits of the key's hash that pick the slots, well mixed.
fn bits(key: &SessionKey) -> u64 {
    let mut hasher = FxHasher::default();
    key.hash(&mut hasher);
    hasher.finish().wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

fn slot(bits: u64, level: u32) -> usize {
    // six bits: they fit
    usize::from(u8::try_from((bits >> (58 - 6 * level)) & 63).unwrap_or(0))
}

impl Trie {
    fn get(&self, key: &SessionKey) -> Option<i64> {
        let bits = bits(key);
        let mut node = self.root.as_deref()?;
        let mut level = 0;
        loop {
            match node {
                Node::Branch(kids) => {
                    node = kids[slot(bits, level)].as_deref()?;
                    level += 1;
                }
                Node::Leaf(entries) => {
                    return entries.iter().find(|(k, _)| k == key).map(|(_, ms)| *ms);
                }
            }
        }
    }

    /// Sets the entry of `key` to what `with` makes of the one it had.
    fn put(&mut self, key: SessionKey, with: impl FnOnce(Option<i64>) -> i64) {
        let bits = bits(&key);
        let mut slot_ref = &mut self.root;
        for level in 0..DEPTH {
            let node = slot_ref.get_or_insert_with(|| {
                Arc::new(Node::Branch(Box::new(std::array::from_fn(|_| None))))
            });
            // shared with another index: copy this node alone
            let Node::Branch(kids) = Arc::make_mut(node) else {
                return;
            };
            slot_ref = &mut kids[slot(bits, level)];
        }
        let leaf = slot_ref.get_or_insert_with(|| Arc::new(Node::Leaf(Vec::new())));
        let Node::Leaf(entries) = Arc::make_mut(leaf) else {
            return;
        };
        match entries.iter_mut().find(|(k, _)| *k == key) {
            Some((_, ms)) => *ms = with(Some(*ms)),
            None => entries.push((key, with(None))),
        }
    }
}
