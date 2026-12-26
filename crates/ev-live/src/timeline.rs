//! Where a session's time went, as spans: the data of the Timeline view.
//! Ported from the old viewer's `flame.rs` (the chart and its axis) and
//! `flame/processes.rs` (the Processes lane), without their drawing.
//!
//! Two stages, both on the runtime, both only while a Timeline watches:
//!
//! - **Spans** ([`SessionTimeline`]): a session's follow keeps, per turn,
//!   the spans of the turn, its steps (model calls, tool runs, approvals,
//!   queued calls, compactions) and the calls code mode made under a
//!   step, in pre-order with their depth. A finished turn never changes,
//!   so its spans are kept and only what the fold touched is walked again
//!   (a delegation event that updates a finished turn's result touches
//!   it). The measured shell processes become the Processes lane.
//!   Published in [`SessionSnap::timeline`](crate::SessionSnap); unwatched,
//!   a follow keeps none.
//! - **Layout** ([`TimelineSnap`]): the watch ([`TimelineWatch`]) places
//!   the spans of the session's turns in rows, each span in the first row
//!   at or below its parent's where it fits, so the spans of a row never
//!   overlap and are ordered by time. The leading finished turns keep
//!   their places from one layout to the next; only the turns after them
//!   are placed again. A subagent call is one span, or, with "Subagent
//!   details" on, its child session's turns under it.
//!
//! Times are milliseconds since the epoch. An open turn's spans end at
//! the newest event folded ([`SessionTimeline::at`]) and are marked
//! `open`: a reader extends them to its own clock.
//!
//! The [`Axis`] maps those times to the chart: busy stretches at one unit
//! per millisecond, and gaps longer than [`IDLE_MS`] folded into short
//! breaks.

/// Which current fold and owner demand produced a session's spans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimelineProvenance {
    pub fold_epoch: u64,
    pub control_revision: u64,
    pub replay_complete: bool,
}

use std::sync::Arc;

use ev_protocol::{Entry, Item, ShellEnd, StepKind, Time, ToolCallItem, Transcript, Turn};
use rustc_hash::FxHashMap;

use crate::row::{self, RowId, tool_id, turn_key};
use crate::tree::Tree;

pub(crate) mod control;
pub mod graph;
mod index;
#[cfg(test)]
mod index_tests;
pub(crate) mod layout;
pub(crate) mod watch;

#[cfg(feature = "probe")]
pub use control::{OwnerState, ReplayGate, hold_replay};
pub use index::{Endpoint, RowIndex};
#[cfg(feature = "probe")]
pub use index::{IndexBuild, IndexMemory, IndexProbe};
pub use layout::{Axis, Break, TimelineSnap, idle_label};
pub use watch::TimelineWatch;
#[cfg(feature = "probe")]
pub use watch::hold_first_look;
#[cfg(feature = "probe")]
pub use watch::{BuildGate, TimelineProbe, TimelineWork};

/// Gaps between busy stretches longer than this fold into a break.
pub const IDLE_MS: i64 = 60_000;
/// The most characters of a label.
const LABEL_CHARS: usize = 80;

/// What a span stands for; it picks the fill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A turn of the session, from its prompt to its end.
    Turn,
    /// Waiting on the model.
    Model,
    /// A tool call that ran.
    Tool,
    /// A `shell` call that ran.
    Shell,
    /// A `subagent` call: the child session's work.
    Subagent,
    /// Waiting on the reader's decision.
    Approval,
    /// A call that waited for the calls before it.
    Queued,
    /// Summarizing older messages.
    Compact,
    /// A shell process the server measured, in the Processes lane.
    Process,
}

/// One span of the chart.
#[derive(Clone, Debug, PartialEq)]
pub struct Span {
    pub start: i64,
    /// For an `open` span, the time the spans were derived at.
    pub end: i64,
    /// Still running: it grows with the clock.
    pub open: bool,
    pub kind: Kind,
    pub label: Arc<str>,
    /// The row of the session's conversation a jump goes to: the call's,
    /// the turn's head; for a subagent's work, the call that started it.
    pub target: Option<RowId>,
    /// Work of a subagent session, shown with "Subagent details" on.
    pub nested: bool,
}

impl Span {
    /// The end, extended to `now` while the span runs.
    pub fn end_at(&self, now: i64) -> i64 {
        if self.open {
            self.end.max(now)
        } else {
            self.end
        }
    }
}

/// A span before it is placed, in pre-order, with its depth under its
/// turn (the turn is 0).
#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub span: Span,
    pub depth: u8,
    /// For a subagent call: the child session's machine as the call names
    /// it (empty for the session's own) and its id.
    pub child: Option<(Arc<str>, Arc<str>)>,
    /// Compact Graph classification, derived only while timing is watched.
    pub graph: graph::GraphMeta,
}

/// The time a stretch of work kept the session busy, each millisecond
/// counted once where steps overlap, in all and by kind.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Busy {
    pub all: i64,
    pub model: i64,
    pub tools: i64,
    pub waiting: i64,
    pub subagents: i64,
}

impl Busy {
    fn add(&mut self, other: Busy) {
        self.all += other.all;
        self.model += other.model;
        self.tools += other.tools;
        self.waiting += other.waiting;
        self.subagents += other.subagents;
    }
}

/// The spans of one turn.
#[derive(Clone, Debug, PartialEq)]
pub struct TurnSpans {
    /// The turn's entry in the transcript.
    pub entry: u32,
    pub finished: bool,
    /// The turn's span first, then its steps in pre-order.
    pub nodes: Box<[Node]>,
    pub busy: Busy,
    /// The stretches its spans cover, joined where less than [`IDLE_MS`]
    /// apart: what the axis is made of.
    pub bounds: Box<[(i64, i64)]>,
}

/// A session's spans as its follow keeps them while watched. Consecutive
/// snapshots share it while nothing it comes from changed.
#[derive(Clone, Debug, Default)]
pub struct SessionTimeline {
    /// Someone watches: an unwatched follow keeps none, which is "not
    /// known", not "no spans".
    pub watched: bool,
    /// Rises whenever the spans change.
    pub revision: u64,
    pub turns: Tree<Arc<TurnSpans>>,
    /// The measured shell processes, ordered by start.
    pub processes: Arc<[Span]>,
    pub(crate) measured_shells: Arc<MeasuredShells>,
    /// The time open spans end at: the newest event folded.
    pub at: i64,
    pub running: bool,
    /// The session's tokens in all.
    pub tokens: i64,
}

/// Only one unambiguous completed process per call is eligible for a split.
type MeasuredShells = FxHashMap<Arc<str>, Option<(i64, i64)>>;

static NO_MEASURED_SHELLS: std::sync::LazyLock<Arc<MeasuredShells>> =
    std::sync::LazyLock::new(Arc::default);

static UNWATCHED: std::sync::LazyLock<Arc<SessionTimeline>> =
    std::sync::LazyLock::new(|| Arc::new(SessionTimeline::default()));

/// What every unwatched snapshot holds, made once for the process.
pub(crate) fn unwatched() -> Arc<SessionTimeline> {
    Arc::clone(&UNWATCHED)
}

/// A follow's keeper of its session's spans.
#[derive(Default)]
pub(crate) struct TimelineLog {
    watching: bool,
    turns: Tree<Arc<TurnSpans>>,
    /// The lowest entry the fold touched since the last walk; everything
    /// from it on is walked again.
    touch: Option<usize>,
    /// Entries before this were walked.
    walked: usize,
    process_dirty: bool,
    revision: u64,
    shown: Option<Arc<SessionTimeline>>,
    /// The `shell` calls met, by call id: when each one's result came
    /// (`None` while it runs). A measured process whose call waited for
    /// it to exit already has the call's span.
    shell_calls: FxHashMap<Arc<str>, Option<i64>>,
}

impl TimelineLog {
    /// Starts or stops keeping the spans. Starting walks the transcript
    /// once, at the next snapshot; stopping drops them.
    pub(crate) fn watch(&mut self, on: bool) {
        if self.watching == on {
            return;
        }
        let revision = self.revision + 1;
        *self = Self {
            watching: on,
            revision,
            ..Self::default()
        };
    }

    pub(crate) fn watching(&self) -> bool {
        self.watching
    }

    /// The fold changed entry `entry`.
    pub(crate) fn touched(&mut self, entry: usize) {
        if self.watching {
            self.touch = Some(self.touch.map_or(entry, |old| old.min(entry)));
        }
    }

    /// Lifecycle events can arrive after the observed invocation result
    /// and need not change a transcript row.
    pub(crate) fn process_changed(&mut self) {
        self.process_dirty |= self.watching;
    }

    /// The transcript was replaced: everything is walked again.
    pub(crate) fn reset(&mut self) {
        let on = self.watching;
        self.watching = !on;
        self.watch(on);
    }

    /// The spans as of `t`, whose newest event happened at `now`: the last
    /// ones while nothing they come from changed.
    pub(crate) fn current(&mut self, t: &Transcript, now: Time) -> Arc<SessionTimeline> {
        if !self.watching {
            return unwatched();
        }
        let end = t.entries.len();
        let from = self
            .touch
            .take()
            .map_or(self.walked, |at| at.min(self.walked));
        if from >= end
            && !self.process_dirty
            && let Some(shown) = &self.shown
        {
            return Arc::clone(shown);
        }
        let keep = self
            .turns
            .partition_point(|turn| (turn.entry as usize) < from);
        self.turns.truncate(keep);
        let mut label = String::new();
        for (at, entry) in t.entries.iter().enumerate().skip(from) {
            if let Entry::Turn(turn) = entry {
                let spans = turn_spans(t, turn, at, now, &mut label, &mut self.shell_calls);
                self.turns.push(Arc::new(spans));
            }
        }
        self.walked = end;
        let at = ms(now);
        let refresh_processes = self.process_dirty || self.shown.is_none();
        let (processes, measurements) = processes(t, &self.shell_calls, at, refresh_processes);
        let measured_shells = if refresh_processes {
            if measurements.is_empty() {
                Arc::clone(&NO_MEASURED_SHELLS)
            } else {
                Arc::new(measurements)
            }
        } else {
            Arc::clone(
                &self
                    .shown
                    .as_ref()
                    .expect("previous snapshot")
                    .measured_shells,
            )
        };
        self.process_dirty = false;
        let running = matches!(t.entries.last(), Some(Entry::Turn(turn)) if turn.end.is_none());
        self.revision += 1;
        let shown = Arc::new(SessionTimeline {
            watched: true,
            revision: self.revision,
            turns: self.turns.clone(),
            processes,
            measured_shells,
            at,
            running,
            tokens: t.state.usage.total(),
        });
        self.shown = Some(Arc::clone(&shown));
        shown
    }
}

/// Milliseconds since the epoch.
pub(crate) fn ms(time: Time) -> i64 {
    time.timestamp_millis()
}

fn record_shell_calls(turn: &Turn, shell_calls: &mut FxHashMap<Arc<str>, Option<i64>>) {
    for item in &turn.items {
        if let Item::Tool(tool) = item
            && tool.call.name == "shell"
        {
            let id = tool.call.id.as_str();
            let end = tool.result.as_ref().map(|r| ms(r.time));
            if let Some(known) = shell_calls.get_mut(id) {
                *known = end;
            } else {
                shell_calls.insert(id.into(), end);
            }
        }
    }
}

/// The spans of the turn at `entry`, its newest event at `now`.
fn turn_spans(
    t: &Transcript,
    turn: &Turn,
    entry: usize,
    now: Time,
    label: &mut String,
    shell_calls: &mut FxHashMap<Arc<str>, Option<i64>>,
) -> TurnSpans {
    let key = turn_key(&turn.id, entry);
    let running = turn.end.is_none();
    let end = turn.end_time(now);
    let steps = turn.steps(now);
    let at_now = ms(end);
    let open = |stop: i64| running && stop >= at_now;
    record_shell_calls(turn, shell_calls);
    let mut nodes = Vec::with_capacity(steps.len() + 1);
    nodes.push(Node {
        span: Span {
            start: ms(turn.start),
            end: at_now,
            open: running,
            kind: Kind::Turn,
            label: prompt(turn).into(),
            target: Some(RowId::of(row::Kind::TurnStart, key)),
            nested: false,
        },
        depth: 0,
        child: None,
        graph: graph::GraphMeta::Span,
    });
    let model: Arc<str> = t.turn_model(entry).unwrap_or("model").into();
    let made = steps.iter().map(|step| {
        let stop = ms(step.end);
        let ended = ended(turn, step);
        let mut node = Node {
            span: Span {
                start: ms(step.start),
                end: stop,
                open: !ended && open(stop),
                kind: Kind::Model,
                label: Arc::clone(&model),
                target: Some(RowId::of(row::Kind::TurnStart, key)),
                nested: false,
            },
            depth: 1,
            child: None,
            graph: graph::GraphMeta::Span,
        };
        match step.kind {
            StepKind::Model => {
                if let Some(call) = step.call
                    && call.first_output_ms > 0
                    && call.first_output_ms < call.duration_ms
                {
                    node.graph = graph::GraphMeta::FirstOutput(
                        ms(call.start).saturating_add(call.first_output_ms),
                    );
                }
            }
            StepKind::Compact => {
                node.span.kind = Kind::Compact;
                node.span.label = "compaction".into();
            }
            StepKind::Approval => {
                node.span.kind = Kind::Approval;
                node.span.label = "approval".into();
                if let Some(Item::Approval { approval, .. }) =
                    step.item.and_then(|i| turn.items.get(i))
                {
                    node.span.target = Some(tool_id(key, &approval.call_id));
                }
            }
            StepKind::Queued | StepKind::Tool => {
                if let Some(tool) = tool_at(turn, step.item) {
                    (node.span.label, node.graph) = tool_label(
                        tool,
                        &t.state.session.cwd,
                        step.kind == StepKind::Tool,
                        label,
                    );
                    node.span.target = Some(tool_id(key, &tool.call.id));
                    node.span.kind = if step.kind == StepKind::Queued {
                        Kind::Queued
                    } else if let Some(child) = &tool.child {
                        node.child =
                            Some((child.machine.as_str().into(), child.session.as_str().into()));
                        Kind::Subagent
                    } else if tool.call.name == "shell" {
                        Kind::Shell
                    } else {
                        Kind::Tool
                    };
                }
            }
        }
        node
    });
    append_steps(t, turn, entry, &steps, made, &mut nodes);
    let busy = busy(turn, &steps);
    let bounds = merge(nodes.iter().map(|n| (n.span.start, n.span.end)).collect());
    TurnSpans {
        entry: u32::try_from(entry).unwrap_or(u32::MAX),
        finished: !running,
        nodes: nodes.into_boxed_slice(),
        busy,
        bounds: bounds.into_boxed_slice(),
    }
}

/// Appends the steps' nodes in pre-order. Code-mode calls sit one level
/// under the run that made them, and the run's label counts them.
fn append_steps(
    t: &Transcript,
    turn: &Turn,
    entry: usize,
    steps: &[ev_protocol::TurnStep],
    made: impl Iterator<Item = Node>,
    out: &mut Vec<Node>,
) {
    let nested = steps.iter().any(|step| {
        step.item
            .is_some_and(|item| t.parent(entry, item).is_some())
    });
    if !nested {
        out.extend(made);
        return;
    }
    let mut made: Vec<_> = made.collect();
    let calls: FxHashMap<&str, usize> = turn
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| match item {
            Item::Tool(tool) => Some((tool.call.id.as_str(), i)),
            _ => None,
        })
        .collect();
    let runs: FxHashMap<usize, usize> = steps
        .iter()
        .enumerate()
        .filter_map(|(i, step)| {
            (step.kind == StepKind::Tool)
                .then_some(step.item.map(|item| (item, i)))
                .flatten()
        })
        .collect();
    let mut parent: Vec<Option<usize>> = vec![None; steps.len()];
    for (i, step) in steps.iter().enumerate() {
        let item = match step.item.and_then(|at| turn.items.get(at)) {
            Some(Item::Approval { approval, .. }) => calls.get(approval.call_id.as_str()).copied(),
            Some(Item::Tool(_)) => step.item,
            _ => None,
        };
        parent[i] = item
            .and_then(|at| t.parent(entry, at))
            .and_then(|id| calls.get(id))
            .and_then(|at| runs.get(at))
            .copied()
            .filter(|&p| p != i);
    }
    // a parent that is itself nested keeps the chain shallow, as the old
    // viewer did: one level under the run that made the call
    for i in 0..parent.len() {
        if let Some(p) = parent[i]
            && parent[p].is_some()
        {
            parent[i] = None;
        }
    }
    let mut kids: Vec<Vec<usize>> = vec![Vec::new(); steps.len()];
    for (i, p) in parent.iter().enumerate() {
        if let Some(p) = p {
            kids[*p].push(i);
        }
    }
    for (i, list) in kids.iter_mut().enumerate() {
        list.sort_by_key(|&k| made[k].span.start);
        if made[i].span.kind == Kind::Tool
            && tool_at(turn, steps[i].item).is_some_and(|tool| tool.call.name == "codemode")
        {
            let count = list
                .iter()
                .filter(|&&k| matches!(made[k].span.kind, Kind::Tool | Kind::Shell))
                .count();
            made[i].span.label = format!("codemode \u{b7} {count} nested calls").into();
        }
    }
    let mut taken: Vec<Option<Node>> = made.into_iter().map(Some).collect();
    for i in 0..steps.len() {
        if parent[i].is_some() {
            continue;
        }
        if let Some(node) = taken[i].take() {
            out.push(node);
        }
        for &k in &kids[i] {
            if let Some(mut node) = taken[k].take() {
                node.depth = 2;
                out.push(node);
            }
        }
    }
}

/// Whether something ended the step: a model call recorded, a result, a
/// decision. A step that ends at the newest event runs only when nothing
/// did.
fn ended(turn: &Turn, step: &ev_protocol::TurnStep) -> bool {
    match step.kind {
        StepKind::Model | StepKind::Compact => step.call.is_some(),
        StepKind::Tool | StepKind::Queued => {
            tool_at(turn, step.item).is_some_and(|tool| tool.result.is_some())
        }
        StepKind::Approval => matches!(
            step.item.and_then(|i| turn.items.get(i)),
            Some(Item::Approval {
                decided: Some(_),
                ..
            })
        ),
    }
}

fn tool_at(turn: &Turn, item: Option<usize>) -> Option<&ToolCallItem> {
    match turn.items.get(item?) {
        Some(Item::Tool(tool)) => Some(tool),
        _ => None,
    }
}

/// A call's label: its tool and its hint, as the call's line has them.
fn tool_label(
    tool: &ToolCallItem,
    cwd: &str,
    graph: bool,
    label: &mut String,
) -> (Arc<str>, graph::GraphMeta) {
    let name = row::hints::display_name(&tool.call.name);
    let hint = row::hints::shared_hint(tool, cwd);
    let graph = if graph {
        graph::GraphMeta::tool(&tool.call, &name, &hint)
    } else {
        graph::GraphMeta::Span
    };
    label.clear();
    label.push_str(&name);
    if !hint.is_empty() && *hint != *name {
        label.push(' ');
        label.push_str(&hint);
    }
    cut(label);
    (label.as_str().into(), graph)
}

/// The turn's prompt as its title, cut for a label.
fn prompt(turn: &Turn) -> String {
    let mut title = ev_protocol::title(turn.prompt().unwrap_or("(no prompt)"));
    cut(&mut title);
    title
}

fn cut(text: &mut String) {
    if text.len() > LABEL_CHARS
        && let Some((at, _)) = text.char_indices().nth(LABEL_CHARS)
    {
        text.truncate(at);
    }
}

/// The time of the turn's steps by kind, each counted once where steps
/// overlap; time spent queued counts for nothing.
fn busy(turn: &Turn, steps: &[ev_protocol::TurnStep]) -> Busy {
    let mut all = Vec::with_capacity(steps.len());
    let mut by: [Vec<(i64, i64)>; 4] = Default::default();
    for step in steps {
        let kind = match step.kind {
            StepKind::Model | StepKind::Compact => 0,
            StepKind::Approval => 2,
            StepKind::Queued => continue,
            StepKind::Tool if tool_at(turn, step.item).is_some_and(|t| t.child.is_some()) => 3,
            StepKind::Tool => 1,
        };
        let stretch = (ms(step.start), ms(step.end));
        by[kind].push(stretch);
        all.push(stretch);
    }
    let [model, tools, waiting, subagents] = by.map(|mut s| union(&mut s));
    Busy {
        all: union(&mut all),
        model,
        tools,
        waiting,
        subagents,
    }
}

/// The time the stretches cover together.
fn union(stretches: &mut [(i64, i64)]) -> i64 {
    stretches.sort_unstable();
    let mut total = 0;
    let mut cursor = i64::MIN;
    for &(from, to) in stretches.iter() {
        let from = from.max(cursor);
        if to > from {
            total += to - from;
        }
        cursor = cursor.max(to);
    }
    total
}

/// `stretches` sorted and joined where less than [`IDLE_MS`] apart.
pub(crate) fn merge(mut stretches: Vec<(i64, i64)>) -> Vec<(i64, i64)> {
    stretches.sort_unstable();
    let mut busy: Vec<(i64, i64)> = Vec::new();
    for (from, to) in stretches {
        let to = to.max(from.saturating_add(1));
        match busy.last_mut() {
            Some(last) if from <= last.1 + IDLE_MS => last.1 = last.1.max(to),
            _ => busy.push((from, to)),
        }
    }
    busy
}

/// The measured shell processes the Processes lane shows: every process
/// whose call did not wait for it to exit (a background process, one
/// still running, one whose tracking was lost), from its start to its
/// exit, its last evidence, or `at` while it runs. A foreground call that
/// waited for its process already has the call's span.
fn processes(
    t: &Transcript,
    shell_calls: &FxHashMap<Arc<str>, Option<i64>>,
    at: i64,
    refresh_measurements: bool,
) -> (Arc<[Span]>, MeasuredShells) {
    if t.state.shell_processes.is_empty() {
        return (Arc::from([]), FxHashMap::default());
    }
    let mut measured = FxHashMap::default();
    let mut out: Vec<Span> = Vec::new();
    for life in t.state.shell_processes.values() {
        let start = ms(life.started);
        let (end, open) = match &life.end {
            Some(ShellEnd::Exited { duration_ms, .. }) => (
                start.saturating_add(i64::try_from(*duration_ms).unwrap_or(i64::MAX)),
                false,
            ),
            Some(ShellEnd::TrackingLost { time, .. }) => (ms(*time).max(start), false),
            None => (at.max(start), true),
        };
        if refresh_measurements {
            let proof = matches!(life.end, Some(ShellEnd::Exited { .. })).then_some((start, end));
            measured
                .entry(Arc::<str>::from(life.call_id.as_str()))
                .and_modify(|proof| *proof = None)
                .or_insert(proof);
        }
        let waited = shell_calls
            .get(life.call_id.as_str())
            .copied()
            .flatten()
            .is_some_and(|result| result >= end);
        if !open && waited && matches!(life.end, Some(ShellEnd::Exited { .. })) {
            continue;
        }
        out.push(Span {
            start,
            end,
            open,
            kind: Kind::Process,
            label: format!("{} \u{b7} {}", life.id, life.command).into(),
            target: None,
            nested: false,
        });
    }
    out.sort_by(|a, b| (a.start, &a.label).cmp(&(b.start, &b.label)));
    (out.into(), measured)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod ordering_tests;
