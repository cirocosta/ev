//! The row model: what a feed draws, one row per visible thing.
//!
//! Contract: a [`Row`] has an id that is stable for its life and derived
//! from what the journal fixes (the sequence number that created it, a
//! tool's call id, a turn's id), never from its position. Its `rev`
//! rises when its body changes. The body is behind an `Arc`, so a
//! snapshot that keeps a row keeps its text without copying it.
//!
//! This derivation is deliberately simple (one row per item, notes for
//! the rest); the real feed model replaces `derive` behind the same
//! signature, which is the only function that reads the transcript.

use std::hash::Hasher;
use std::sync::Arc;

use rustc_hash::FxHasher;

mod derive;

pub use derive::duplicate_id;
pub(crate) use derive::{EntryIndex, derive};

/// A row's identity, stable while the row lives.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct RowId(pub u64);

/// What kind of thing an id names, so two kinds never collide on a key.
#[derive(Copy, Clone)]
pub(crate) enum Kind {
    Setup,
    TurnStart,
    User,
    /// An assistant message and the stream tail that precedes it share
    /// this kind and key, so the recorded message takes the tail's id.
    Model,
    Thinking,
    Tool,
    TurnEnd,
    Approval,
    Question,
    Note,
}

impl RowId {
    /// An id from a kind and a key the journal fixes.
    pub(crate) fn of(kind: Kind, key: u64) -> Self {
        // splitmix64 finalizer over the key and kind.
        let mut x = key.wrapping_add((kind as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Self(x ^ (x >> 31))
    }
}

/// The hash of a string a journal fixes (a call id, a turn id).
pub(crate) fn text_key(text: &str) -> u64 {
    let mut hasher = FxHasher::default();
    hasher.write(text.as_bytes());
    hasher.finish()
}

/// One row of a session's feed.
#[derive(Clone, Debug)]
pub struct Row {
    pub id: RowId,
    /// Rises when the body changes: a tool gets its result, a stream
    /// grows.
    pub rev: u32,
    pub depth: u8,
    pub body: Arc<RowBody>,
}

impl Row {
    /// Whether `other` is this very row: the same id and revision and the
    /// same body allocation. This is the `same` for `Tree::diff`: cheap,
    /// and never reads a text.
    pub fn same(&self, other: &Self) -> bool {
        self.id == other.id && self.rev == other.rev && Arc::ptr_eq(&self.body, &other.body)
    }
}

/// How a tool call stands.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ToolState {
    Running,
    Done,
    Failed,
}

/// The content of a row.
#[derive(Debug, PartialEq, Eq)]
pub enum RowBody {
    Setup {
        cwd: Arc<str>,
    },
    TurnStart {
        turn: u32,
    },
    User {
        text: Arc<str>,
    },
    /// One row per recorded assistant message for now.
    Assistant {
        text: Arc<str>,
    },
    Thinking {
        text: Arc<str>,
    },
    Tool {
        name: Arc<str>,
        summary: Arc<str>,
        state: ToolState,
        output: Option<Arc<str>>,
    },
    /// The live tail of streamed text, the last row while a model call
    /// streams.
    Stream {
        text: Arc<str>,
    },
    TurnEnd {
        status: Arc<str>,
    },
    Note {
        text: Arc<str>,
    },
}
