//! Placing spans in rows, and the axis they are drawn on.

use std::sync::Arc;

use rustc_hash::FxHashSet;

use super::{Busy, Kind, RowIndex, SessionTimeline, Span, TurnSpans, merge};
use crate::tree::Tree;

/// The share of the busy time all breaks take together, at most.
const BREAKS_SHARE: f64 = 0.3;
/// The share one break takes, at most.
const BREAK_SHARE: f64 = 0.06;

#[cfg(feature = "probe")]
thread_local! {
    static LOOKUPS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// What the Timeline view draws: the session's spans placed in rows, the
/// Processes lane's rows, the axis, and the totals.
#[derive(Clone, Debug, Default)]
pub struct TimelineSnap {
    /// The session's spans arrived (its replay ended) and are watched.
    pub ready: bool,
    /// Whether subagent calls were opened into their sessions' work.
    pub details: bool,
    /// Rises with every layout.
    pub generation: u64,
    /// The rows of operations, top to bottom; the spans of a row are
    /// ordered by start and never overlap.
    pub rows: Vec<Tree<Span>>,
    /// The rows of the Processes lane, laid out the same way.
    pub processes: Vec<Tree<Span>>,
    /// Worker-prepared endpoints, in source row/index order, both lanes.
    pub endpoints: Vec<Arc<RowIndex>>,
    #[cfg(feature = "probe")]
    pub index_probe: super::IndexProbe,
    #[cfg(feature = "probe")]
    pub index_build: super::IndexBuild,
    pub axis: Axis,
    /// The first start and the last end of all spans.
    pub start: i64,
    pub end: i64,
    /// When open spans were derived; they end there or at the clock.
    pub at: i64,
    pub running: bool,
    pub busy: Busy,
    pub tokens: i64,
    /// How many spans the rows hold, both lanes.
    pub spans: usize,
}

impl TimelineSnap {
    /// The end of the range as of `now`: an open span grows with it.
    pub fn end_at(&self, now: i64) -> i64 {
        if self.running {
            self.end.max(now)
        } else {
            self.end
        }
    }

    /// The row `row` of both lanes, operations first.
    pub fn row(&self, row: usize) -> Option<&Tree<Span>> {
        self.rows
            .get(row)
            .or_else(|| self.processes.get(row.checked_sub(self.rows.len())?))
    }

    /// How many rows both lanes hold.
    pub fn row_count(&self) -> usize {
        self.rows.len() + self.processes.len()
    }
}

/// A folded stretch of idle time.
#[derive(Clone, Debug, PartialEq)]
pub struct Break {
    /// Where it lies on the axis.
    pub start: f64,
    pub end: f64,
    /// The real time it stands for, in milliseconds.
    pub idle: i64,
}

/// Maps real time onto the chart: busy stretches at one unit per
/// millisecond, and long gaps between them folded into short breaks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Axis {
    /// Real start and end in milliseconds, axis start, and scale.
    pieces: Vec<(i64, i64, f64, f64)>,
    /// Indexes of actual busy pieces; a folded gap can also have scale > 1.
    busy: Vec<usize>,
    pub breaks: Vec<Break>,
    /// The axis's length up to the last busy end.
    pub length: f64,
}

impl Axis {
    #[inline]
    fn compared() {
        #[cfg(feature = "probe")]
        LOOKUPS.with(|count| count.set(count.get() + 1));
    }

    #[cfg(feature = "probe")]
    /// Starts counting axis lookup predicates on the calling thread.
    pub fn reset_lookup_comparisons() {
        LOOKUPS.with(|count| count.set(0));
    }

    #[cfg(feature = "probe")]
    /// Axis lookup predicates on this thread since the last reset.
    pub fn lookup_comparisons() -> u64 {
        LOOKUPS.with(std::cell::Cell::get)
    }
    /// The axis of the busy stretches `busy`, sorted and joined.
    #[allow(clippy::cast_precision_loss)] // an axis needs no precision
    pub fn new(busy: &[(i64, i64)]) -> Self {
        let total: f64 = busy.iter().map(|(a, b)| (b - a) as f64).sum();
        let gaps = busy.len().saturating_sub(1);
        let width = (total * BREAK_SHARE).min(total * BREAKS_SHARE / gaps.max(1) as f64);
        let mut axis = Self::default();
        for (i, &(from, to)) in busy.iter().enumerate() {
            if i > 0 {
                let gap_from = busy[i - 1].1;
                let scale = width / (from - gap_from).max(1) as f64;
                axis.breaks.push(Break {
                    start: axis.length,
                    end: axis.length + width,
                    idle: from - gap_from,
                });
                axis.pieces.push((gap_from, from, axis.length, scale));
                axis.length += width;
            }
            axis.busy.push(axis.pieces.len());
            axis.pieces.push((from, to, axis.length, 1.0));
            axis.length += (to - from) as f64;
        }
        axis.length = axis.length.max(1.0);
        axis
    }

    /// Where time `t` falls on the axis. `hint` is the piece the last time
    /// fell in, which the next one most often does when times come in
    /// order. A time after the last piece runs on at its scale, so an
    /// open span grows past the axis's length.
    #[allow(clippy::cast_precision_loss)]
    pub fn at(&self, t: i64, hint: &mut usize) -> f64 {
        let Some(first) = self.pieces.first() else {
            return 0.0;
        };
        if t <= first.0 {
            return 0.0;
        }
        let fits = |i: usize| {
            Self::compared();
            self.pieces.get(i).is_some_and(|p| p.1 >= t) && (i == 0 || self.pieces[i - 1].1 < t)
        };
        if !fits(*hint) {
            *hint = self
                .pieces
                .partition_point(|&(_, to, _, _)| {
                    Self::compared();
                    to < t
                })
                .min(self.pieces.len() - 1);
        }
        let (from, _, start, scale) = self.pieces[*hint];
        start + (t - from) as f64 * scale
    }

    /// The time at axis position `position`; past the end, at the last
    /// piece's scale.
    pub fn time_at(&self, position: f64) -> i64 {
        self.time(position, false)
    }

    /// The latest integer timestamp at or before `position`, clamped to
    /// the first busy time. Useful for inclusive end-time searches.
    pub fn time_before(&self, position: f64) -> i64 {
        self.time(position, true)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn time(&self, position: f64, floor: bool) -> i64 {
        let at = position.max(0.0);
        let i = self.pieces.partition_point(|&(from, to, start, scale)| {
            Self::compared();
            start + (to - from) as f64 * scale < at
        });
        let Some(&(from, _, start, scale)) = self.pieces.get(i).or_else(|| self.pieces.last())
        else {
            return 0;
        };
        let time = (at - start) / scale.max(f64::MIN_POSITIVE);
        from + (if floor { time.floor() } else { time.round() }) as i64
    }

    /// The busy piece containing or following `position`. Only the last
    /// piece extends to `end`, for an open turn; the lookup is binary.
    #[allow(clippy::cast_precision_loss)]
    pub fn busy_at_or_after(&self, position: f64, end: i64) -> Option<(i64, i64, f64)> {
        let last = *self.busy.last()?;
        let extend = |i: usize| {
            let (from, to, start, _) = self.pieces[i];
            (from, if i == last { to.max(end) } else { to }, start)
        };
        let at = self.busy.partition_point(|&index| {
            Self::compared();
            let (from, to, start) = extend(index);
            start + ((to - from) as f64) < position
        });
        self.busy.get(at).map(|&index| extend(index))
    }

    /// The busy stretches of the axis, in order: each one's real start
    /// and end, and where it starts on the axis (one unit a millisecond).
    pub fn busy(&self) -> impl Iterator<Item = (i64, i64, f64)> + '_ {
        self.busy
            .iter()
            .map(|&index| self.pieces[index])
            .map(|(from, to, start, _)| (from, to, start))
    }

    /// The real time the axis starts at.
    pub fn first(&self) -> i64 {
        self.pieces.first().map_or(0, |p| p.0)
    }
}

/// A finished turn placed in the rows, and the rows as they stood after
/// it, to start again from.
struct Placed {
    turn: Arc<TurnSpans>,
    stamp: u64,
    rows: Vec<u32>,
    frontier: Vec<i64>,
}

/// The rows of a watch, kept from one layout to the next: the leading
/// finished turns keep their places.
#[derive(Default)]
pub(crate) struct Layout {
    rows: Vec<Tree<Span>>,
    /// Where each row's last span ends.
    frontier: Vec<i64>,
    placed: Vec<Placed>,
    details: bool,
    generation: u64,
    #[cfg(feature = "probe")]
    index_probe: super::IndexProbe,
}

/// The spans of the children a turn's subagent calls opened into, found
/// by their call's child id.
pub(crate) trait Children {
    /// The child session the call names, if the watch follows it.
    fn get(&self, machine: &str, id: &str) -> Option<&SessionTimeline>;
}

impl Layout {
    /// Release interval state while keeping publication and probe identity.
    pub(crate) fn clear(&mut self) {
        self.rows = Vec::new();
        self.frontier = Vec::new();
        self.placed = Vec::new();
        self.details = false;
    }

    /// Carried geometry remains passive until current-fold spans qualify.
    pub(crate) fn waiting(&mut self, previous: &TimelineSnap) -> Option<TimelineSnap> {
        if !previous.ready {
            return None;
        }
        let mut snap = previous.clone();
        snap.ready = false;
        #[cfg(feature = "probe")]
        {
            snap.index_build = super::IndexBuild::default();
        }
        self.generation += 1;
        snap.generation = self.generation;
        Some(snap)
    }

    /// Lays out `own` (the session's spans) with its subagent calls opened
    /// into `children` when `details` is on. `ready`: the spans arrived.
    pub(crate) fn build(
        &mut self,
        own: &SessionTimeline,
        children: &dyn Children,
        details: bool,
        ready: bool,
        previous: Option<&TimelineSnap>,
    ) -> TimelineSnap {
        if details != self.details {
            self.placed.clear();
            self.details = details;
        }
        let stamp_of = |turn: &TurnSpans| -> u64 {
            if !details {
                return 0;
            }
            let mut stamp = 0u64;
            for node in &turn.nodes {
                if let Some((machine, id)) = &node.child {
                    let child = children.get(machine, id).map_or(0, |c| c.revision + 1);
                    stamp = stamp.rotate_left(7) ^ child;
                }
            }
            stamp
        };
        // the leading turns placed before and unchanged keep their places
        let mut kept = 0;
        for (placed, turn) in self.placed.iter().zip(own.turns.iter()) {
            if !Arc::ptr_eq(&placed.turn, turn) || placed.stamp != stamp_of(turn) {
                break;
            }
            kept += 1;
        }
        self.placed.truncate(kept);
        if let Some(last) = self.placed.last() {
            self.rows.truncate(last.rows.len());
            for (row, &len) in self.rows.iter_mut().zip(&last.rows) {
                row.truncate(len as usize);
            }
            self.frontier.clone_from(&last.frontier);
        } else {
            self.rows.clear();
            self.frontier.clear();
        }
        let mut busy = Busy::default();
        let mut bounds: Vec<(i64, i64)> = Vec::new();
        for (k, turn) in own.turns.iter().enumerate() {
            busy.add(turn.busy);
            bounds.extend_from_slice(&turn.bounds);
            if k < kept {
                continue;
            }
            self.place_turn(turn, children, details);
            if turn.finished && self.placed.len() == k {
                self.placed.push(Placed {
                    turn: Arc::clone(turn),
                    stamp: stamp_of(turn),
                    rows: self.rows.iter().map(|r| len32(r.len())).collect(),
                    frontier: self.frontier.clone(),
                });
            }
        }
        let mut processes: Vec<Tree<Span>> = Vec::new();
        let mut frontier: Vec<i64> = Vec::new();
        for span in own.processes.iter() {
            bounds.push((span.start, span.end));
            let at = frontier.iter().position(|&f| f <= span.start);
            let at = at.unwrap_or_else(|| {
                frontier.push(i64::MIN);
                processes.push(Tree::new());
                frontier.len() - 1
            });
            frontier[at] = if span.open {
                i64::MAX
            } else {
                span.end.max(span.start)
            };
            processes[at].push(span.clone());
        }
        let busy_stretches = merge(bounds);
        let start = busy_stretches.first().map_or(own.at, |b| b.0);
        let end = busy_stretches.last().map_or(own.at, |b| b.1);
        self.generation += 1;
        let spans = self.rows.iter().map(Tree::len).sum::<usize>()
            + processes.iter().map(Tree::len).sum::<usize>();
        let axis = Axis::new(&busy_stretches);
        let mut snap = TimelineSnap {
            ready,
            details,
            generation: self.generation,
            rows: self.rows.clone(),
            processes,
            endpoints: Vec::new(),
            #[cfg(feature = "probe")]
            index_probe: self.index_probe.clone(),
            #[cfg(feature = "probe")]
            index_build: super::IndexBuild::default(),
            axis,
            start,
            end,
            at: own.at,
            running: own.running,
            busy,
            tokens: own.tokens,
            spans,
        };
        snap.build_index(previous);
        snap
    }

    /// Places a turn's nodes, each in the first row at or below its
    /// parent's where it fits, with a subagent call's child under it.
    fn place_turn(&mut self, turn: &TurnSpans, children: &dyn Children, details: bool) {
        // the row each depth last placed at: a node's children search from
        // the row under their parent's
        let mut rows_of: [usize; 8] = [0; 8];
        let mut expanded = FxHashSet::default();
        for node in &turn.nodes {
            let depth = usize::from(node.depth).min(rows_of.len() - 1);
            let from = if depth == 0 {
                0
            } else {
                rows_of[depth - 1] + 1
            };
            let at = self.place(&node.span, from);
            rows_of[depth] = at;
            if !details || node.span.kind != Kind::Subagent {
                continue;
            }
            let Some((machine, id)) = &node.child else {
                continue;
            };
            // a decision can split one call. place the child's full
            // history once, even though both spans link to it.
            if let Some(target) = node.span.target
                && !expanded.insert(target)
            {
                continue;
            }
            let Some(child) = children.get(machine, id) else {
                continue;
            };
            // the child's work, under the call; its own subagent calls do
            // not open further
            let mut child_rows: [usize; 8] = [0; 8];
            for child_turn in &child.turns {
                for inner in &child_turn.nodes {
                    let d = usize::from(inner.depth).min(child_rows.len() - 1);
                    let from = if d == 0 {
                        at + 1
                    } else {
                        child_rows[d - 1] + 1
                    };
                    let mut span = inner.span.clone();
                    span.nested = true;
                    span.target = node.span.target;
                    child_rows[d] = self.place(&span, from);
                }
            }
        }
    }

    /// Puts `span` in the first row at or below `from` whose last span
    /// ends by its start, and returns that row.
    fn place(&mut self, span: &Span, from: usize) -> usize {
        let mut at = from;
        while self.frontier.get(at).is_some_and(|&f| f > span.start) {
            at += 1;
        }
        if self.frontier.len() <= at {
            self.frontier.resize(at + 1, i64::MIN);
            self.rows.resize_with(at + 1, Tree::new);
        }
        // an open span can grow past its recorded end before the next
        // layout; reserve its row so end-time searches remain ordered
        self.frontier[at] = if span.open {
            i64::MAX
        } else {
            span.end.max(span.start)
        };
        self.rows[at].push(span.clone());
        at
    }
}

fn len32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// An idle stretch in the fewest characters: `6m`, `2h 10m`, `3d`.
pub fn idle_label(ms: i64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        ..60 => format!("{}m", minutes.max(1)),
        60..1440 if minutes % 60 == 0 => format!("{}h", minutes / 60),
        60..1440 => format!("{}h {}m", minutes / 60, minutes % 60),
        _ => format!("{}d", minutes / 1440),
    }
}
