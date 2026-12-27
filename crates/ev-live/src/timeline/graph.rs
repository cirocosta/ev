//! Aggregate call time, derived from watched timing nodes without a transcript.
//!
//! Parallel work adds. Invocation time and uncovered self time are separate:
//! each invocation is clipped before merging, including followed child work.

use std::borrow::Cow;
use std::cmp::Reverse;
use std::sync::{Arc, LazyLock};

use ev_protocol::ToolCall;
use rustc_hash::FxHashMap;

use super::{Kind, Node, SessionTimeline, Span};
use crate::RowId;
use crate::directory::SessionKey;
use crate::row::tools::argument;

mod walk;
use walk::{Result, Walk};
pub mod flame;
mod job;
pub(crate) use job::{Fact, Inputs, Numeric};
pub use job::{GraphQuery, GraphSnapshot};
#[cfg(feature = "probe")]
mod probe;
#[cfg(feature = "probe")]
pub use probe::DropProbe;
#[cfg(feature = "probe")]
pub use probe::{GraphGate, GraphPhase, GraphProbe, GraphWork};

static UNATTRIBUTED: LazyLock<Arc<str>> = LazyLock::new(|| Arc::from("Unattributed within turns"));

static PHASES: LazyLock<[Arc<str>; 5]> = LazyLock::new(|| {
    [
        "Before first output",
        "After first output",
        "Before process start",
        "Process lifetime",
        "After measured exit",
    ]
    .map(Arc::from)
});

static LABELS: LazyLock<[Arc<str>; 9]> = LazyLock::new(|| {
    [
        "command",
        "files",
        "search",
        "subagent",
        "tools",
        "compaction",
        "waiting",
        "queued",
        "Unattributed within call",
    ]
    .map(Arc::from)
});

#[cfg(test)]
mod cancel_tests;
#[cfg(test)]
mod tests;

/// Classification that cannot be recovered from a truncated Chart label.
/// Plain nodes reuse their span kind and label; only tool operations retain
/// another label. This metadata exists only in watched session timelines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GraphMeta {
    #[default]
    Span,
    Command(Arc<str>, Arc<str>, Option<Arc<str>>),
    FirstOutput(i64),
    Files(Arc<str>),
    Search(Arc<str>),
    Subagent(Arc<str>),
    Tool(Arc<str>),
}

impl GraphMeta {
    pub(super) fn tool(call: &ToolCall, shown_name: &str, hint: &Arc<str>) -> Self {
        let clipped_hint = || {
            hint.char_indices()
                .nth(super::LABEL_CHARS)
                .map_or_else(|| Arc::clone(hint), |(at, _)| Arc::from(&hint[..at]))
        };
        match call.name.as_str() {
            "shell" => Self::Command(
                shell_key(call, hint),
                call.id.as_str().into(),
                matches!(argument(call, "action"), "" | "run")
                    .then(|| Arc::from(argument(call, "command"))),
            ),
            "read_file" | "edit_file" | "write_file" => Self::Files(clipped_hint()),
            "glob_files" | "grep_files" => Self::Search(clipped_hint()),
            "subagent" => Self::Subagent(clipped_hint()),
            _ => Self::Tool(shown_name.into()),
        }
    }

    fn keys(&self, span: &Span) -> (GraphKey, Option<&Arc<str>>) {
        let (label, operation) = match self {
            Self::Command(label, _, _) => (&LABELS[0], Some(label)),
            Self::Files(label) => (&LABELS[1], Some(label)),
            Self::Search(label) => (&LABELS[2], Some(label)),
            Self::Subagent(label) => (&LABELS[3], Some(label)),
            Self::Tool(label) => (&LABELS[4], Some(label)),
            Self::Span | Self::FirstOutput(_) => (
                match span.kind {
                    Kind::Model | Kind::Turn => &span.label,
                    Kind::Compact => &LABELS[5],
                    Kind::Approval => &LABELS[6],
                    Kind::Queued => &LABELS[7],
                    _ => &LABELS[4],
                },
                None,
            ),
        };
        (
            GraphKey {
                kind: Some(span.kind),
                label: Arc::clone(label),
                identity: None,
            },
            operation.filter(|s| !s.is_empty()),
        )
    }

    /// The retained operation label, if classification needs one.
    #[cfg(any(test, feature = "perf"))]
    pub(crate) fn operation(&self) -> Option<&Arc<str>> {
        match self {
            Self::Span | Self::FirstOutput(_) => None,
            Self::Command(s, _, _)
            | Self::Files(s)
            | Self::Search(s)
            | Self::Subagent(s)
            | Self::Tool(s) => Some(s),
        }
    }
}

// Graph identity follows the old raw first-line hint. Chart's structural
// preview can omit SSH transport or combine script lines, merging distinct calls.
fn shell_key(call: &ToolCall, hint: &Arc<str>) -> Arc<str> {
    let raw = match argument(call, "action") {
        "" | "run" => Cow::Borrowed(argument(call, "command")),
        action => Cow::Owned(format!("{action} {}", argument(call, "id"))),
    };
    let raw = raw.trim();
    let (first, suffix) = raw
        .split_once('\n')
        .map_or((raw, ""), |(first, _)| (first.trim_end(), " ..."));
    let borrowed = first
        .char_indices()
        .nth(super::LABEL_CHARS)
        .map(|(at, _)| &first[..at])
        .or_else(|| suffix.is_empty().then_some(first));
    if let Some(label) = borrowed {
        if label == hint.as_ref() {
            Arc::clone(hint)
        } else {
            label.into()
        }
    } else {
        let label = first.chars().chain(suffix.chars()).take(super::LABEL_CHARS);
        if label.clone().eq(hint.chars()) {
            Arc::clone(hint)
        } else {
            label.collect::<String>().into()
        }
    }
}

/// A sibling's identity before duration sorting; None is the session root.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct GraphKey {
    pub kind: Option<Kind>,
    pub label: Arc<str>,
    /// Exact shell script for grouping; labels remain bounded.
    pub identity: Option<Arc<str>>,
}

/// Aggregate and inclusive milliseconds. Children are sorted stably by
/// descending aggregate duration; equal durations retain source order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphFrame {
    pub key: GraphKey,
    pub aggregate_ms: i64,
    pub inclusive_ms: i64,
    /// Unique transcript destination, only in the owner journal.
    pub target: Option<RowId>,
    /// Present only for an individual turn, not an operation group.
    pub turn: Option<TurnTiming>,
    pub children: Vec<GraphFrame>,
}

/// Real, clipped turn bounds and the union of top-level activities.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TurnTiming {
    pub entry: u32,
    pub start: i64,
    pub end: i64,
    pub covered_ms: i64,
    /// Sum before taking the union; concurrent activities add.
    pub activity_ms: i64,
    pub target: Option<crate::RowId>,
}

/// One already-qualified followed session. Only root calls can expand to
/// this level; this pure builder does not acquire demand or claim readiness.
pub struct GraphChild<'a> {
    pub key: &'a SessionKey,
    pub timeline: &'a SessionTimeline,
}

/// Aggregate one session and one followed child level over real timestamps.
/// Inputs must already satisfy the caller's current-fold receipt checks.
/// `as_of` extends open spans; the builder never reads a clock or transcript.
pub fn aggregate(
    root_key: &SessionKey,
    root: &SessionTimeline,
    children: &[GraphChild<'_>],
    range: Option<(i64, i64)>,
    as_of: i64,
) -> GraphFrame {
    aggregate_walk(root_key, root, children, range, as_of, &mut Walk::new(None))
        .expect("uncancelled aggregation")
}

/// The Hot Paths aggregate without layout or publication, for measurements.
#[cfg(feature = "perf")]
pub(crate) fn aggregate_hot_paths(root_key: &SessionKey, root: &SessionTimeline) -> GraphFrame {
    profile_walk(
        root_key,
        root,
        &[],
        None,
        root.at,
        Grouping::HotPaths,
        &mut Walk::new(None),
    )
    .expect("uncancelled aggregation")
    .0
}

fn aggregate_walk(
    root_key: &SessionKey,
    root: &SessionTimeline,
    children: &[GraphChild<'_>],
    range: Option<(i64, i64)>,
    as_of: i64,
    walk: &mut Walk<'_>,
) -> Result<GraphFrame> {
    profile_walk(
        root_key,
        root,
        children,
        range,
        as_of,
        Grouping::Turns,
        walk,
    )
    .map(|(frame, _)| frame)
}

/// Which ownership path the profile groups. Chart is a separate projection.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Grouping {
    #[default]
    HotPaths,
    Turns,
}

fn profile_walk(
    root_key: &SessionKey,
    root: &SessionTimeline,
    children: &[GraphChild<'_>],
    range: Option<(i64, i64)>,
    as_of: i64,
    group: Grouping,
    walk: &mut Walk<'_>,
) -> Result<(GraphFrame, i64)> {
    walk.check()?;
    let mut indexed = FxHashMap::default();
    for child in children {
        walk.visit()?;
        indexed.insert(
            (child.key.machine.as_ref(), child.key.id.as_ref()),
            child.timeline,
        );
    }
    let children = indexed;
    let context = Context {
        machine: &root_key.machine,
        children,
        as_of,
    };
    let mut output = Builder::new(GraphKey {
        kind: None,
        label: "session".into(),
        identity: None,
    });
    let range = range.unwrap_or((i64::MIN, i64::MAX));
    let mut earliest = i64::MAX;
    let mut latest = i64::MIN;
    let mut coverage = Vec::new();
    for turn in &root.turns {
        walk.visit()?;
        let Some(head) = turn.nodes.first() else {
            continue;
        };
        let Some(clip) = clipped(&head.span, range, as_of) else {
            continue;
        };
        earliest = earliest.min(clip.0);
        latest = latest.max(clip.1);
        let mut frame = (group == Grouping::Turns).then(|| {
            Builder::new(GraphKey {
                kind: Some(Kind::Turn),
                label: Arc::clone(&head.span.label),
                identity: None,
            })
        });
        coverage.clear();
        context.add(
            frame.as_mut().unwrap_or(&mut output),
            &turn.nodes[1..],
            root,
            clip,
            true,
            &mut coverage,
            walk,
        )?;
        let activity_ms = if group == Grouping::Turns {
            coverage
                .iter()
                .fold(0i64, |sum, &clip| sum.saturating_add(duration(clip)))
        } else {
            0
        };
        let covered_ms = union(&mut coverage, walk)?;
        if let Some(mut frame) = frame {
            frame.inclusive_ms = duration(clip);
            frame.turn = Some(TurnTiming {
                entry: turn.entry,
                start: clip.0,
                end: clip.1,
                covered_ms,
                activity_ms,
                target: head.span.target,
            });
            frame.aggregate_ms = frame.child_sum(walk)?;
            // Turns stay separate even when their labels match. The
            // session root never merges siblings in this grouping.
            output.children.push(frame);
        } else {
            let unobserved = duration(clip).saturating_sub(covered_ms);
            if unobserved > 0 {
                let mut unknown = Builder::new(GraphKey {
                    kind: None,
                    label: Arc::clone(&UNATTRIBUTED),
                    identity: None,
                });
                unknown.inclusive_ms = unobserved;
                unknown.aggregate_ms = unobserved;
                output.merge(unknown, walk)?;
            }
        }
    }
    output.aggregate_ms = output.child_sum(walk)?;
    for child in &output.children {
        walk.visit()?;
        output.inclusive_ms = output.inclusive_ms.saturating_add(child.inclusive_ms);
    }
    Ok((output.finish(walk)?, latest.saturating_sub(earliest).max(0)))
}

struct Context<'a> {
    machine: &'a str,
    children: FxHashMap<(&'a str, &'a str), &'a SessionTimeline>,
    as_of: i64,
}

impl Context<'_> {
    // nodes are the existing depth-1/2 pre-order, not an arbitrary source tree.
    // coverage returns immediate invocation intervals, flattening child turns.
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    fn add(
        &self,
        parent: &mut Builder,
        nodes: &[Node],
        owner: &SessionTimeline,
        range: (i64, i64),
        external: bool,
        coverage: &mut Vec<(i64, i64)>,
        walk: &mut Walk<'_>,
    ) -> Result<()> {
        let mut at = 0;
        while let Some(node) = nodes.get(at) {
            walk.visit()?;
            let mut end = at + 1;
            while nodes.get(end).is_some_and(|child| child.depth > node.depth) {
                walk.visit()?;
                end += 1;
            }
            let descendants = &nodes[at + 1..end];
            at = end;
            if node.span.kind == Kind::Process {
                continue;
            }
            let Some(clip) = clipped(&node.span, range, self.as_of) else {
                continue;
            };
            if node.span.kind == Kind::Turn {
                self.add(parent, descendants, owner, clip, external, coverage, walk)?;
                continue;
            }
            coverage.push(clip);
            let (group_key, operation) = node.graph.keys(&node.span);
            let mut leaf = Builder::new(GraphKey {
                kind: group_key.kind,
                label: operation
                    .cloned()
                    .unwrap_or_else(|| Arc::clone(&group_key.label)),
                identity: match &node.graph {
                    GraphMeta::Command(_, _, identity) => identity.clone(),
                    _ => None,
                },
            });
            leaf.aggregate_ms = duration(clip);
            leaf.inclusive_ms = duration(clip);
            leaf.target = external.then_some(node.span.target).flatten();
            let mut covered = Vec::new();
            let child =
                external
                    .then_some(node.child.as_ref())
                    .flatten()
                    .and_then(|(machine, session)| {
                        let machine = if machine.is_empty() {
                            self.machine
                        } else {
                            machine
                        };
                        self.children.get(&(machine, session.as_ref())).copied()
                    });
            let has_children =
                !descendants.is_empty() || child.is_some_and(|c| !c.turns.is_empty());
            self.add(
                &mut leaf,
                descendants,
                owner,
                clip,
                external,
                &mut covered,
                walk,
            )?;
            if let Some(child) = child {
                for turn in &child.turns {
                    walk.visit()?;
                    let Some(head) = turn.nodes.first() else {
                        continue;
                    };
                    if let Some(clip) = clipped(&head.span, clip, self.as_of) {
                        self.add(
                            &mut leaf,
                            &turn.nodes[1..],
                            child,
                            clip,
                            false,
                            &mut covered,
                            walk,
                        )?;
                    }
                }
            }
            if !has_children {
                phase_spans(node, owner, clip, &mut leaf, walk)?;
            }
            if has_children {
                let own = duration(clip).saturating_sub(union(&mut covered, walk)?);
                if own > 0 {
                    let mut waiting = Builder::new(GraphKey {
                        kind: group_key.kind,
                        label: Arc::clone(&LABELS[8]),
                        identity: None,
                    });
                    waiting.aggregate_ms = own;
                    waiting.inclusive_ms = own;
                    waiting.target = leaf.target;
                    leaf.merge(waiting, walk)?;
                }
            }
            leaf.aggregate_ms = leaf.aggregate_ms.max(leaf.child_sum(walk)?);
            if operation.is_some() {
                let mut group = Builder::new(group_key);
                group.aggregate_ms = leaf.aggregate_ms;
                group.inclusive_ms = leaf.inclusive_ms;
                group.target = leaf.target;
                // Add the operation to the shared group directly. A
                // temporary group would allocate a child list per call.
                parent.merge(group, walk)?.merge(leaf, walk)?;
            } else {
                parent.merge(leaf, walk)?;
            }
        }
        Ok(())
    }
}

/// Split a measured invocation only when its own evidence supplies a valid
/// boundary. Clip the pieces separately; no inferred CPU or transport time.
fn phase_spans(
    node: &Node,
    owner: &SessionTimeline,
    clip: (i64, i64),
    leaf: &mut Builder,
    walk: &mut Walk<'_>,
) -> Result<()> {
    let start = node.span.start;
    let end = node.span.end;
    let target = leaf.target;
    let mut add = |label: usize, kind: Kind, from: i64, to: i64| {
        let ms = duration((from.max(clip.0), to.min(clip.1))).max(0);
        if ms == 0 {
            return Ok(());
        }
        let mut phase = Builder::new(GraphKey {
            kind: Some(kind),
            label: Arc::clone(&PHASES[label]),
            identity: None,
        });
        phase.aggregate_ms = ms;
        phase.inclusive_ms = ms;
        phase.target = target;
        leaf.merge(phase, walk)?;
        Ok(())
    };
    match &node.graph {
        GraphMeta::FirstOutput(at) if start < *at && *at < end && !node.span.open => {
            add(0, Kind::Model, start, *at)?;
            add(1, Kind::Model, *at, end)?;
        }
        GraphMeta::Command(_, call, _) if node.span.kind == Kind::Shell && !node.span.open => {
            if let Some(Some((spawn, exit))) = owner.measured_shells.get(call)
                && start <= *spawn
                && spawn < exit
                && *exit <= end
            {
                add(2, Kind::Shell, start, *spawn)?;
                add(3, Kind::Process, *spawn, *exit)?;
                add(4, Kind::Shell, *exit, end)?;
            }
        }
        _ => {}
    }
    Ok(())
}

struct Builder {
    key: GraphKey,
    aggregate_ms: i64,
    inclusive_ms: i64,
    turn: Option<TurnTiming>,
    target: Option<RowId>,
    children: Vec<Builder>,
    index: FxHashMap<GraphKey, usize>,
}

impl Builder {
    fn new(key: GraphKey) -> Self {
        Self {
            key,
            aggregate_ms: 0,
            inclusive_ms: 0,
            turn: None,
            target: None,
            children: Vec::new(),
            index: FxHashMap::default(),
        }
    }

    /// Adds a child's totals and returns its place in the aggregate.
    fn merge(&mut self, other: Self, walk: &mut Walk<'_>) -> Result<&mut Self> {
        const LINEAR: usize = 4;
        walk.visit()?;
        // Most operation groups have only a handful of children. Build
        // their index once, when a fifth distinct key arrives.
        let at = if self.index.is_empty() {
            self.children
                .iter()
                .position(|child| child.key == other.key)
        } else {
            self.index.get(&other.key).copied()
        };
        if let Some(at) = at {
            let same = &mut self.children[at];
            same.aggregate_ms = same.aggregate_ms.saturating_add(other.aggregate_ms);
            same.inclusive_ms = same.inclusive_ms.saturating_add(other.inclusive_ms);
            same.target = same.target.filter(|id| Some(*id) == other.target);
            for child in other.children {
                same.merge(child, walk)?;
            }
            Ok(same)
        } else {
            if self.children.len() == LINEAR {
                self.index.reserve(LINEAR + 1);
                self.index.extend(
                    self.children
                        .iter()
                        .enumerate()
                        .map(|(i, child)| (child.key.clone(), i)),
                );
            }
            let at = self.children.len();
            if !self.index.is_empty() {
                self.index.insert(other.key.clone(), at);
            }
            self.children.push(other);
            Ok(&mut self.children[at])
        }
    }

    fn child_sum(&self, walk: &mut Walk<'_>) -> Result<i64> {
        let mut sum = 0i64;
        for child in &self.children {
            walk.visit()?;
            sum = sum.saturating_add(child.aggregate_ms);
        }
        Ok(sum)
    }

    fn finish(mut self, walk: &mut Walk<'_>) -> Result<GraphFrame> {
        walk.visit()?;
        if self.children.len() > 1 {
            walk.sort()?;
        }
        self.children.sort_by_key(|child| {
            Reverse(
                child
                    .turn
                    .as_ref()
                    .map_or(child.inclusive_ms, |turn| turn.activity_ms),
            )
        });
        walk.check()?;
        let mut children = Vec::with_capacity(self.children.len());
        for child in self.children {
            children.push(child.finish(walk)?);
        }
        Ok(GraphFrame {
            key: self.key,
            aggregate_ms: self.aggregate_ms,
            inclusive_ms: self.inclusive_ms,
            turn: self.turn,
            target: self.target,
            children,
        })
    }
}

fn clipped(span: &Span, range: (i64, i64), as_of: i64) -> Option<(i64, i64)> {
    let clip = (span.start.max(range.0), span.end_at(as_of).min(range.1));
    (clip.1 > clip.0).then_some(clip)
}

fn duration(clip: (i64, i64)) -> i64 {
    clip.1.saturating_sub(clip.0)
}

fn union(spans: &mut [(i64, i64)], walk: &mut Walk<'_>) -> Result<i64> {
    if spans.len() > 1 {
        walk.sort()?;
    }
    spans.sort_unstable();
    walk.check()?;
    let mut end = i64::MIN;
    let mut sum = 0i64;
    for &(start, stop) in spans.iter() {
        walk.visit()?;
        sum = sum.saturating_add(stop.saturating_sub(start.max(end)).max(0));
        end = end.max(stop);
    }
    Ok(sum)
}
