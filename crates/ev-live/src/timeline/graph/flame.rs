//! Immutable flame layout, built in the same cancellable worker as timing.
//! Intervals here are weights, not journal timestamps. Each child is wholly
//! inside its parent; a parent's uncovered tail never appears as a child.
use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHasher};

use super::{GraphFrame, Kind, Walk, walk::Result};
use crate::RowId;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct FrameId(u64);

impl FrameId {
    pub fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Debug)]
pub struct FlameBar {
    pub id: FrameId,
    pub start: u64,
    pub end: u64,
    pub depth: usize,
    pub label: Arc<str>,
    pub kind: Option<Kind>,
    pub target: Option<RowId>,
    pub observed_ms: u64,
    pub self_ms: u64,
    pub weight_text: Arc<str>,
    pub observed_text: Arc<str>,
    pub self_text: Arc<str>,
}

impl FlameBar {
    pub fn weight(&self) -> u64 {
        self.end - self.start
    }
}

#[derive(Debug, Default)]
struct Level {
    // Within each logarithmic width bucket, frames are ordered by start.
    // Querying a zoom needs neither per-frame items nor a scan over tiny bars.
    bins: Vec<Vec<usize>>,
}

#[derive(Debug, Default)]
pub struct Flame {
    bars: Vec<FlameBar>,
    levels: Vec<Level>,
    by_id: FxHashMap<FrameId, usize>,
    pub window_ms: u64,
}

#[derive(Default)]
struct Totals {
    weight: u64,
    observed: u64,
    exclusive: u64,
}

impl Flame {
    pub fn frame(&self, id: FrameId) -> Option<&FlameBar> {
        self.by_id.get(&id).map(|&index| &self.bars[index])
    }

    pub fn root(&self) -> Option<&FlameBar> {
        self.bars.first()
    }

    pub fn bar(&self, index: usize) -> &FlameBar {
        &self.bars[index]
    }

    pub fn depth(&self) -> usize {
        self.levels.len()
    }

    /// Visits only bins of potentially wide-enough frames and the intervals
    /// intersecting the horizontal view. No temporary allocation is needed.
    pub fn visible(
        &self,
        depth: usize,
        bounds: Range<u64>,
        min_weight: u64,
        mut visit: impl FnMut(usize, &FlameBar),
    ) {
        let Some(level) = self.levels.get(depth) else {
            return;
        };
        if bounds.is_empty() {
            return;
        }
        let min_weight = min_weight.max(1);
        for bin in level.bins.iter().skip(min_weight.ilog2() as usize) {
            let from = bin.partition_point(|&index| self.bars[index].end <= bounds.start);
            for &index in &bin[from..] {
                let bar = &self.bars[index];
                if bar.start >= bounds.end {
                    break;
                }
                if (bar.end.min(bounds.end) - bar.start.max(bounds.start)) >= min_weight {
                    visit(index, bar);
                }
            }
        }
    }

    pub(super) fn build(root: &GraphFrame, walk: &mut Walk<'_>) -> Result<Self> {
        let mut profile = Self::default();
        let mut totals = Vec::new();
        let mut first = i64::MAX;
        let mut last = i64::MIN;
        for turn in &root.children {
            walk.visit()?;
            if let Some(turn) = &turn.turn {
                first = first.min(turn.start);
                last = last.max(turn.end);
            }
        }
        profile.window_ms = positive(last.saturating_sub(first));
        weights(root, true, profile.window_ms, &mut totals, walk)?;
        if totals[0].weight != 0 {
            let mut at = 0;
            profile.place(root, None, 0, 0, &totals, &mut at, walk)?;
        }
        Ok(profile)
    }

    #[allow(clippy::too_many_arguments)]
    fn place(
        &mut self,
        frame: &GraphFrame,
        parent: Option<FrameId>,
        depth: usize,
        start: u64,
        totals: &[Totals],
        at: &mut usize,
        walk: &mut Walk<'_>,
    ) -> Result<()> {
        walk.visit()?;
        let t = &totals[*at];
        *at += 1;
        let mut hash = FxHasher::default();
        parent.hash(&mut hash);
        if let Some(turn) = &frame.turn {
            turn.entry.hash(&mut hash);
        } else {
            frame.key.hash(&mut hash);
        }
        let id = FrameId(hash.finish());
        let end = start.saturating_add(t.weight);
        if t.weight != 0 {
            let label = if parent.is_none() {
                Arc::from("Session")
            } else {
                Arc::clone(&frame.key.label)
            };
            let index = self.bars.len();
            self.bars.push(FlameBar {
                id,
                start,
                end,
                depth,
                label,
                kind: frame.key.kind,
                target: frame.turn.as_ref().and_then(|turn| turn.target),
                observed_ms: t.observed,
                self_ms: t.exclusive,
                weight_text: duration(t.weight).into(),
                observed_text: duration(t.observed).into(),
                self_text: duration(t.exclusive).into(),
            });
            self.by_id.insert(id, index);
            if self.levels.len() <= depth {
                self.levels.resize_with(depth + 1, Level::default);
            }
            let bin = t.weight.ilog2() as usize;
            let bins = &mut self.levels[depth].bins;
            if bins.len() <= bin {
                bins.resize_with(bin + 1, Vec::new);
            }
            bins[bin].push(index);
        }
        let mut left = start;
        for child in &frame.children {
            let width = totals[*at].weight;
            self.place(child, Some(id), depth + 1, left, totals, at, walk)?;
            left = left.saturating_add(width);
        }
        Ok(())
    }
}

fn weights(
    frame: &GraphFrame,
    root: bool,
    window: u64,
    out: &mut Vec<Totals>,
    walk: &mut Walk<'_>,
) -> Result<u64> {
    walk.visit()?;
    let index = out.len();
    out.push(Totals::default());
    let mut children = 0u64;
    for child in &frame.children {
        children = children.saturating_add(weights(child, false, 0, out, walk)?);
    }
    let observed = frame.turn.as_ref().map_or_else(
        || {
            if root {
                window
            } else {
                positive(frame.inclusive_ms)
            }
        },
        |turn| positive(turn.end.saturating_sub(turn.start)),
    );
    let exclusive = if root {
        0
    } else if let Some(turn) = &frame.turn {
        // This is unknown/otherwise unattributed, not measured harness CPU.
        observed.saturating_sub(positive(turn.covered_ms))
    } else {
        positive(frame.aggregate_ms.max(frame.inclusive_ms)).saturating_sub(children)
    };
    let weight = children.saturating_add(exclusive);
    out[index] = Totals {
        weight,
        observed,
        exclusive,
    };
    Ok(weight)
}

fn positive(ms: i64) -> u64 {
    u64::try_from(ms).unwrap_or(0)
}

pub fn duration(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms} ms")
    } else if ms < 60_000 {
        format!("{}.{:02} s", ms / 1_000, ms % 1_000 / 10)
    } else {
        format!("{}m {:02}s", ms / 60_000, ms / 1_000 % 60)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline::graph::{GraphKey, TurnTiming};

    fn frame(label: &str, elapsed: i64, children: Vec<GraphFrame>) -> GraphFrame {
        GraphFrame {
            key: GraphKey {
                kind: None,
                label: label.into(),
            },
            aggregate_ms: elapsed,
            inclusive_ms: elapsed,
            turn: None,
            children,
        }
    }

    #[test]
    fn overlap_adds_and_uncovered_turn_tail_is_not_a_child() {
        let mut turn = frame(
            "parallel",
            180,
            vec![frame("A", 100, vec![]), frame("B", 80, vec![])],
        );
        turn.turn = Some(TurnTiming {
            entry: 1,
            start: 10,
            end: 130,
            covered_ms: 100,
            activity_ms: 180,
            target: None,
        });
        let root = frame("session", 180, vec![turn]);
        let flame = Flame::build(&root, &mut Walk::new(None)).unwrap();
        assert_eq!(flame.window_ms, 120);
        assert_eq!(flame.root().unwrap().weight(), 200);
        let mut children = Vec::new();
        flame.visible(2, 95..110, 1, |_, bar| children.push((bar.start, bar.end)));
        children.sort_unstable();
        assert_eq!(children, [(0, 100), (100, 180)]);
        flame.visible(2, 180..200, 1, |_, _| {
            panic!("uncovered time was attributed")
        });
    }

    #[test]
    fn zoom_removes_subpixel_and_nonintersecting_frames() {
        let mut root = frame(
            "session",
            0,
            (0..501)
                .map(|i| frame(&i.to_string(), if i == 500 { 16 } else { 1 }, vec![]))
                .collect(),
        );
        let mut walk = Walk::new(None);
        let profile = Flame::build(&root, &mut walk).unwrap();
        let mut found = Vec::new();
        profile.visible(1, 498..516, 2, |_, bar| found.push(bar.label.clone()));
        assert_eq!(found.as_slice(), [Arc::<str>::from("500")]);
        root.children.swap(0, 500);
        let moved = Flame::build(&root, &mut walk).unwrap();
        let id = profile
            .bars
            .iter()
            .find(|bar| bar.label.as_ref() == "500")
            .unwrap()
            .id;
        assert_eq!(moved.frame(id).unwrap().start, 0);
    }
}
