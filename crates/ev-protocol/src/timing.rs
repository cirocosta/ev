//! The server's always-on duration histograms.
use serde::{Deserialize, Serialize};

// fields default so a viewer still reads a server that predates them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Timing {
    /// Time spent in each journal sync.
    pub journal_sync: Histogram,
    /// Time threads blocked on a contended lock taken through the session
    /// crate's `lock` helper, including each session's own lock.
    pub lock_wait: Histogram,
    /// Turn-thread time by regime since the server started, all sessions.
    pub turn: Regimes,
    /// The same for each loaded session that has spent any, by id.
    pub sessions: Vec<SessionTiming>,
    /// Subscriber counts since the server started, all sessions.
    pub fanout: Fanout,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionTiming {
    pub id: String,
    pub turn: Regimes,
    pub fanout: Fanout,
    /// The session's subscriptions, by subscription id.
    pub subscribers: Vec<SubscriberTiming>,
}
/// One subscription's own counts. `sent` counts the frames its event
/// stream took from the queue, so a subscription no stream reads sends
/// none; `removed` is 1 once the session removed it; `reattached` counts
/// the stream's attaches again before this one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SubscriberTiming {
    pub id: u64,
    /// Whether it lets the session unload, as a viewer's does.
    pub passive: bool,
    pub fanout: Fanout,
}
/// What a session's subscribers' queues took and could not take.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Fanout {
    /// Records and frames queued, one for each subscriber that took one.
    pub sent: u64,
    /// Transient frames a full queue could not take.
    pub dropped: u64,
    /// Subscribers removed because their full queue could not take a
    /// record or a `live` frame.
    pub removed: u64,
    /// Event streams that attached again to a loaded session after their
    /// subscription ended, within the same response.
    pub reattached: u64,
    /// The most frames a stream found waiting in its queue when it read
    /// from it, or the queue's 1024 once one was full; for the server, the
    /// most of any session.
    pub deepest: u64,
}
/// How a turn thread's wall time splits. Work a turn hands to other
/// threads stays in the regime the turn thread waits in.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Regimes {
    /// Everything outside the other regimes.
    pub other_ns: u64,
    /// Provider calls (model turns, compaction, diagram repair, goal
    /// audit) and the hosted Claude Code runtime's run.
    pub model_ns: u64,
    /// Tool calls, including a subagent wait inside one.
    pub tools_ns: u64,
    /// Waiting for a person's approval or answer.
    pub human_ns: u64,
    /// Writing and syncing journal records.
    pub journal_ns: u64,
    /// Blocked on a contended lock in the session code.
    pub lock_ns: u64,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Histogram {
    /// The exclusive upper edge of every bucket but the last, in
    /// nanoseconds and strictly increasing. The last bucket has no edge.
    pub upper_ns: Vec<u64>,
    /// Durations counted in each bucket: one more than `upper_ns` has.
    pub counts: Vec<u64>,
    /// The sum of `counts`.
    pub count: u64,
    /// The sum of the recorded durations in nanoseconds, wrapping at
    /// 2^64.
    pub sum_ns: u64,
}
