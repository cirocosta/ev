//! Desk owns only the current receipt and a small navigation/geometry scratch.
use std::sync::Arc;

use ev_live::timeline::TimelineWatch;
use ev_live::timeline::graph::flame::{Flame, FrameId};
use ev_live::timeline::graph::{GraphQuery, GraphSnapshot, Grouping};

#[derive(Default)]
pub(crate) struct Breakdown {
    snapshot: Option<Arc<GraphSnapshot>>,
    seen: u64,
    query: Option<GraphQuery>,
    ticket: u64,
    refresh: bool,
    pub grouping: Grouping,
    // The frame identifier follows the causal path, not its sorted rank.
    pub pick: Option<FrameId>,
    pub focus: Option<FrameId>,
    /// Nested weight-space sections, independent of chronological Chart ranges.
    pub sections: Vec<std::ops::Range<u64>>,
    pub scratch: Vec<usize>,
    pub metrics: [String; 3],
    metric_values: Option<[u64; 3]>,
}

impl Breakdown {
    pub fn stale(&self, watch: &TimelineWatch) -> bool {
        watch.graph_slot().generation() != self.seen
    }

    pub fn sync(&mut self, watch: &TimelineWatch, range: Option<(i64, i64)>, now: i64) {
        let scope_changed = self
            .query
            .is_none_or(|query| query.range != range || query.grouping != self.grouping);
        if scope_changed || self.refresh {
            self.refresh = false;
            self.ticket += 1;
            self.query = Some(GraphQuery {
                ticket: self.ticket,
                range,
                as_of: now,
                grouping: self.grouping,
            });
            if scope_changed {
                self.pick = None;
                self.focus = None;
                self.sections.clear();
            }
            watch.graph_slot().watch(true);
            watch.set_graph(self.query);
        }
        if self.stale(watch) {
            let (snapshot, seen) = watch.graph_slot().load_with_generation();
            self.seen = seen;
            if snapshot.query == self.query && snapshot.ownership_epoch == watch.ownership_epoch() {
                if let Some(old) = self.snapshot.replace(snapshot) {
                    watch.retire_graph(old);
                }
                if let Some(profile) = self.profile() {
                    let pick = self.pick.filter(|id| profile.frame(*id).is_some());
                    let focus = self.focus.filter(|id| profile.frame(*id).is_some());
                    self.pick = pick;
                    if self.focus != focus {
                        self.sections.clear();
                    }
                    self.focus = focus;
                }
            } else {
                watch.retire_graph(snapshot);
            }
        }
    }

    pub fn stop(&mut self, watch: &TimelineWatch) {
        if self.query.take().is_some() {
            watch.graph_slot().watch(false);
            watch.set_graph(None);
        }
        if let Some(snapshot) = self.snapshot.take() {
            watch.retire_graph(snapshot);
        }
        self.seen = 0;
    }

    pub fn refresh(&mut self) {
        self.refresh = true;
    }

    pub fn set_metrics(&mut self, values: [u64; 3]) {
        if self.metric_values == Some(values) {
            return;
        }
        for (target, value) in self.metrics.iter_mut().zip(values) {
            target.clear();
            super::write_duration(target, i64::try_from(value).unwrap_or(i64::MAX));
        }
        self.metric_values = Some(values);
    }

    pub fn running(&self) -> bool {
        self.snapshot
            .as_ref()
            .is_some_and(|snapshot| snapshot.running)
    }

    pub fn profile(&self) -> Option<&Arc<Flame>> {
        let snap = self.snapshot.as_ref()?;
        (snap.ready && snap.query == self.query).then_some(())?;
        snap.flame.as_ref()
    }
}
