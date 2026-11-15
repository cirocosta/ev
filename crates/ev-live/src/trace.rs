//! Timestamps along two paths whose latency a reader feels, for tests and
//! perf runs only (the crate's `probe` feature; nothing of this exists in
//! a normal build). Recording is off until [`start`], so a long run with
//! the feature on keeps nothing it was not asked to.
//!
//! A streamed change (a frame of a session's event stream, persisted or
//! not), by session and the count of frames the session folded so far:
//!
//! 1. [`Hop::Received`]: the source handed the batch over (`Batch::received`,
//!    stamped where the client read it off the stream);
//! 2. [`Hop::Applied`]: the follow folded it;
//! 3. [`Hop::Published`]: a snapshot that holds it was published;
//! 4. [`Hop::Taken`]: the window took that snapshot (or a later one);
//! 5. [`Hop::Presented`]: the frame that took it painted.
//!
//! An open request, by session: [`Hop::OpenReceived`] (the instance socket
//! read it), [`Hop::OpenMatched`] (the directory search found the session),
//! [`Hop::OpenTab`] (the tab exists: the tab bar shows it), and
//! [`Hop::OpenContent`] (the tab's first frame with rows in view).
//!
//! [`deltas`] and [`opens`] turn the marks into the time each hop took,
//! and [`table`] prints p50, p95 and max per hop.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// A point on one of the paths.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Hop {
    /// `a..=b`: the frames of the session the batch holds.
    Received,
    /// `a`: the frames folded so far.
    Applied,
    /// `a`: the snapshot's generation; `b`: the frames it holds.
    Published,
    /// `a`: the generation of the snapshot the window took.
    Taken,
    /// `a`: the generation the painted frame shows.
    Presented,
    OpenReceived,
    OpenMatched,
    OpenTab,
    OpenContent,
}

/// One timestamp.
#[derive(Clone, Copy, Debug)]
pub struct Mark {
    pub hop: Hop,
    /// [`session`] of the session's id.
    pub session: u64,
    pub a: u64,
    pub b: u64,
    pub at: Instant,
}

static ON: AtomicBool = AtomicBool::new(false);
static MARKS: Mutex<Vec<Mark>> = Mutex::new(Vec::new());

/// Clears what was recorded and records from now on.
pub fn start() {
    if let Ok(mut marks) = MARKS.lock() {
        marks.clear();
    }
    ON.store(true, Ordering::SeqCst);
}

/// Stops recording and returns what was recorded.
pub fn take() -> Vec<Mark> {
    ON.store(false, Ordering::SeqCst);
    MARKS
        .lock()
        .map(|mut marks| std::mem::take(&mut *marks))
        .unwrap_or_default()
}

/// A copy of what was recorded so far; recording goes on.
pub fn marks() -> Vec<Mark> {
    MARKS.lock().map(|marks| marks.clone()).unwrap_or_default()
}

/// Whether marks are recorded: a caller with work to do for a mark skips
/// it when not.
pub fn on() -> bool {
    ON.load(Ordering::Relaxed)
}

/// Records a mark, when recording.
pub fn mark(hop: Hop, session: u64, a: u64, b: u64, at: Instant) {
    if !on() {
        return;
    }
    if let Ok(mut marks) = MARKS.lock() {
        marks.push(Mark {
            hop,
            session,
            a,
            b,
            at,
        });
    }
}

/// The key of a session's marks: a hash of its id.
pub fn session(id: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = rustc_hash::FxHasher::default();
    id.hash(&mut hasher);
    hasher.finish()
}

/// The hops of the stream path, in order.
pub const DELTA_HOPS: [&str; 5] = [
    "received -> applied",
    "applied -> published",
    "published -> taken",
    "taken -> presented",
    "received -> presented",
];

/// For every frame of `session` that went the whole way, how long each
/// hop of [`DELTA_HOPS`] took.
pub fn deltas(marks: &[Mark], session: u64) -> Vec<[Duration; 5]> {
    let of = |hop: Hop| -> Vec<&Mark> {
        let mut found: Vec<&Mark> = marks
            .iter()
            .filter(|m| m.hop == hop && m.session == session)
            .collect();
        found.sort_by_key(|m| m.at);
        found
    };
    let (received, applied, published) = (of(Hop::Received), of(Hop::Applied), of(Hop::Published));
    let (taken, presented) = (of(Hop::Taken), of(Hop::Presented));
    let mut out = Vec::new();
    for batch in &received {
        for frame in batch.a..=batch.b {
            let after = |list: &[&Mark], from: Instant, hit: &dyn Fn(&Mark) -> bool| {
                list.iter()
                    .find(|m| m.at >= from && hit(m))
                    .map(|m| (m.at, m.a))
            };
            let Some((applied_at, _)) = after(&applied, batch.at, &|m| m.a >= frame) else {
                continue;
            };
            let Some((published_at, generation)) = after(&published, applied_at, &|m| m.b >= frame)
            else {
                continue;
            };
            let Some((taken_at, _)) = after(&taken, published_at, &|m| m.a >= generation) else {
                continue;
            };
            let Some((presented_at, _)) = after(&presented, taken_at, &|m| m.a >= generation)
            else {
                continue;
            };
            out.push([
                applied_at - batch.at,
                published_at - applied_at,
                taken_at - published_at,
                presented_at - taken_at,
                presented_at - batch.at,
            ]);
        }
    }
    out
}

/// The hops of the open path, in order.
pub const OPEN_HOPS: [&str; 4] = [
    "received -> matched",
    "matched -> tab",
    "tab -> content",
    "received -> content",
];

/// For every session whose open went the whole way, how long each hop of
/// [`OPEN_HOPS`] took.
pub fn opens(marks: &[Mark]) -> Vec<[Duration; 4]> {
    let first = |hop: Hop, session: u64, from: Instant| {
        marks
            .iter()
            .filter(|m| m.hop == hop && m.session == session && m.at >= from)
            .map(|m| m.at)
            .min()
    };
    marks
        .iter()
        .filter(|m| m.hop == Hop::OpenReceived)
        .filter_map(|asked| {
            let matched = first(Hop::OpenMatched, asked.session, asked.at)?;
            let tab = first(Hop::OpenTab, asked.session, matched)?;
            let content = first(Hop::OpenContent, asked.session, tab)?;
            Some([
                matched - asked.at,
                tab - matched,
                content - tab,
                content - asked.at,
            ])
        })
        .collect()
}

/// p50, p95 and max of each hop of `rows` under `names`, one line each.
pub fn table<const N: usize>(names: [&str; N], rows: &[[Duration; N]]) -> String {
    use std::fmt::Write as _;
    let mut out = format!(
        "{:<24} {:>10} {:>10} {:>10} {:>6}\n",
        "hop", "p50", "p95", "max", "n"
    );
    for (k, name) in names.iter().enumerate() {
        let mut values: Vec<Duration> = rows.iter().map(|r| r[k]).collect();
        values.sort();
        let at = |q: f64| -> Duration {
            if values.is_empty() {
                return Duration::ZERO;
            }
            // nearest rank
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                clippy::cast_precision_loss
            )]
            let rank = ((q * values.len() as f64).ceil() as usize).clamp(1, values.len());
            values[rank - 1]
        };
        let _ = writeln!(
            out,
            "{name:<24} {:>10.2?} {:>10.2?} {:>10.2?} {:>6}",
            at(0.5),
            at(0.95),
            at(1.0),
            values.len()
        );
    }
    out
}
