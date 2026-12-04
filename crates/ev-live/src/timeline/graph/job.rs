//! One owned blocking aggregation and the latest small request, never input history.

use std::sync::Arc;

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::{GraphChild, Grouping, SessionKey, SessionTimeline, Walk, profile_walk};

use super::flame::Flame;

/// Only the Graph inputs consumed by numeric aggregation. None selects Chart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GraphQuery {
    pub ticket: u64,
    pub range: Option<(i64, i64)>,
    pub as_of: i64,
    pub grouping: Grouping,
}

/// A receipt-checked answer; the aggregate is built off the UI thread.
#[derive(Debug, Default)]
pub struct GraphSnapshot {
    pub query: Option<GraphQuery>,
    pub generation: u64,
    pub ownership_epoch: u64,
    pub input_revision: u64,
    /// Root timing satisfies the current-fold acquisition receipt.
    pub qualified: bool,
    /// Root and every demanded child have completed their current replay.
    pub ready: bool,
    /// Root journal has an open turn at this receipt.
    pub running: bool,
    /// Demanded children, then those with current receipts and complete replays.
    pub children: usize,
    pub qualified_children: usize,
    pub replayed_children: usize,
    pub aggregate_ms: i64,
    pub inclusive_ms: i64,
    pub flame: Option<Arc<Flame>>,
    #[cfg(feature = "probe")]
    dropped: Option<super::probe::SnapshotDrop>,
}

impl GraphSnapshot {
    #[cfg(feature = "probe")]
    pub fn observe_drop(&mut self, probe: &super::DropProbe, bytes: usize) {
        drop(self.dropped.replace(probe.payload(bytes)));
    }
}

/// Receipt lower bounds are stable when another consumer acquires/releases.
/// Current owner control revision and unrelated Slot generations are excluded.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fact {
    pub key: SessionKey,
    pub lease: (u64, u64),
    pub receipt_generation: u64,
    pub receipt_control: u64,
    pub fold_epoch: u64,
    pub pointer: usize,
    pub revision: u64,
    pub qualified: bool,
    pub replay_complete: bool,
}

/// Captured only when starting the one job; no pending copy is retained.
pub(crate) struct Inputs(pub Vec<(SessionKey, Arc<SessionTimeline>)>);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    epoch: u64,
    query: GraphQuery,
    input: u64,
    qualified: bool,
    ready: bool,
}

struct Answer {
    running: bool,
    aggregate_ms: i64,
    inclusive_ms: i64,
    flame: Arc<Flame>,
}

struct Running {
    key: Key,
    cancel: CancellationToken,
    join: JoinHandle<Option<Answer>>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Publication {
    Unpublished,
    Chart,
    Graph(Key),
}

pub(crate) struct Numeric {
    facts: Vec<Fact>,
    revision: u64,
    wanted: Option<Key>,
    job: Option<Running>,
    completed: Option<(Key, Option<Answer>)>,
    current: Option<(Key, Answer)>,
    published: Publication,
    generation: u64,
    epoch: u64,
    #[cfg(feature = "probe")]
    pub probe: super::GraphProbe,
}

impl Default for Numeric {
    fn default() -> Self {
        Self {
            facts: Vec::new(),
            revision: 0,
            wanted: None,
            job: None,
            completed: None,
            current: None,
            published: Publication::Chart,
            generation: 0,
            epoch: 0,
            #[cfg(feature = "probe")]
            probe: super::GraphProbe::default(),
        }
    }
}

impl Numeric {
    #[cfg(feature = "probe")]
    pub(crate) fn with_probe(probe: super::GraphProbe) -> Self {
        Self {
            probe,
            ..Self::default()
        }
    }

    pub(crate) fn matches(&self, facts: &[Fact]) -> bool {
        self.facts == facts
    }

    pub(crate) fn request(
        &mut self,
        epoch: u64,
        query: Option<GraphQuery>,
        facts: Vec<Fact>,
        qualified: bool,
        ready: bool,
    ) {
        self.epoch = epoch;
        if facts != self.facts {
            self.facts = facts;
            self.revision += 1;
        }
        self.wanted = query.map(|query| Key {
            epoch,
            query,
            input: self.revision,
            qualified,
            ready,
        });
        if let Some(job) = &self.job
            && Some(job.key) != self.wanted
        {
            job.cancel.cancel();
        }
        if let Some((key, frame)) = self.completed.take()
            && Some(key) == self.wanted
            && let Some(frame) = frame
        {
            self.current = Some((key, frame));
            #[cfg(feature = "probe")]
            self.probe.update(|work| work.retained = true);
        }
        if self.wanted.is_none_or(|key| !key.qualified) {
            self.clear();
        }
    }

    pub(crate) fn needs_job(&self) -> bool {
        self.job.is_none()
            && self.wanted.is_some_and(|key| {
                key.qualified
                    && self
                        .current
                        .as_ref()
                        .is_none_or(|(current, _)| *current != key)
            })
    }

    pub(crate) fn start(&mut self, inputs: Inputs, parent: &CancellationToken) {
        assert!(self.needs_job());
        let key = self.wanted.expect("Graph query");
        let cancel = parent.child_token();
        let stopped = cancel.clone();
        #[cfg(feature = "probe")]
        let probe = self.probe.clone();
        #[cfg(feature = "probe")]
        self.probe.update(|work| {
            work.jobs += 1;
            work.active += 1;
            work.peak_active = work.peak_active.max(work.active);
        });
        let join = tokio::task::spawn_blocking(move || {
            run(
                inputs,
                key.query,
                &stopped,
                #[cfg(feature = "probe")]
                &probe,
            )
        });
        self.job = Some(Running { key, cancel, join });
    }

    pub(crate) async fn joined(&mut self) {
        let Some(job) = &mut self.job else {
            return std::future::pending().await;
        };
        let output = (&mut job.join).await.ok().flatten();
        let job = self.job.take().expect("joined job");
        #[cfg(feature = "probe")]
        self.probe.update(|work| {
            work.active -= 1;
            work.joined += 1;
            work.cancelled += u64::from(job.cancel.is_cancelled());
        });
        self.completed = Some((job.key, output));
    }

    pub(crate) fn snapshot(&self) -> Option<GraphSnapshot> {
        if self.published == self.wanted.map_or(Publication::Chart, Publication::Graph) {
            return None;
        }
        let mut snap = GraphSnapshot {
            ownership_epoch: self.epoch,
            input_revision: self.revision,
            ..GraphSnapshot::default()
        };
        snap.children = self.facts.len().saturating_sub(1);
        for child in self.facts.iter().skip(1) {
            snap.qualified_children += usize::from(child.qualified);
            snap.replayed_children += usize::from(child.replay_complete);
        }
        if let Some(key) = self.wanted {
            snap.query = Some(key.query);
            snap.ownership_epoch = key.epoch;
            snap.input_revision = key.input;
            snap.qualified = key.qualified;
            if key.qualified {
                let (current, frame) = self.current.as_ref()?;
                if *current != key {
                    return None;
                }
                snap.aggregate_ms = frame.aggregate_ms;
                snap.inclusive_ms = frame.inclusive_ms;
                snap.ready = key.ready;
                snap.running = frame.running;
                snap.flame = Some(Arc::clone(&frame.flame));
            }
        }
        snap.generation = self.generation + 1;
        Some(snap)
    }

    pub(crate) fn published(&mut self) {
        self.generation += 1;
        self.published = self.wanted.map_or(Publication::Chart, Publication::Graph);
    }

    fn clear(&mut self) {
        self.current = None;
        #[cfg(feature = "probe")]
        self.probe.update(|work| work.retained = false);
    }

    pub(crate) async fn suspend(&mut self) {
        if let Some(job) = &self.job {
            job.cancel.cancel();
        }
        if self.job.is_some() {
            self.joined().await;
        }
        self.completed = None;
        self.clear();
        self.facts.clear();
        self.wanted = None;
        // keep counters and force a fresh receipt-derived result on resume.
        if self.published != Publication::Chart {
            self.published = Publication::Unpublished;
        }
    }
}

// consuming Inputs in this function releases the captured timing owners
// before the blocking task completes; only the private aggregate is returned.
fn run(
    inputs: Inputs,
    query: GraphQuery,
    cancel: &CancellationToken,
    #[cfg(feature = "probe")] probe: &super::GraphProbe,
) -> Option<Answer> {
    let (root_key, root) = inputs.0.first().expect("qualified root input");
    let mut walk = Walk::new(Some(cancel));
    #[cfg(feature = "probe")]
    {
        walk.probe = Some(probe);
    }
    let mut children = Vec::with_capacity(inputs.0.len().saturating_sub(1));
    for (key, timeline) in inputs.0.iter().skip(1) {
        walk.visit().ok()?;
        children.push(GraphChild { key, timeline });
    }
    let result = profile_walk(
        root_key,
        root,
        &children,
        query.range,
        query.as_of.max(root.at),
        query.grouping,
        &mut walk,
    )
    .and_then(|(frame, window)| {
        let flame = Flame::build(&frame, window, &mut walk)?;
        Ok(Answer {
            running: root.running,
            aggregate_ms: frame.aggregate_ms,
            inclusive_ms: frame.inclusive_ms,
            flame: Arc::new(flame),
        })
    })
    .ok();
    #[cfg(feature = "probe")]
    probe.section(super::GraphPhase::Result, cancel);
    if cancel.is_cancelled() {
        #[cfg(feature = "probe")]
        probe.section(super::GraphPhase::Drop, cancel);
        drop(result);
        drop(children);
        drop(inputs);
        None
    } else {
        drop(children);
        drop(inputs);
        result
    }
}
