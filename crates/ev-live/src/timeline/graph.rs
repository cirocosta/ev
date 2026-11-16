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
use crate::directory::SessionKey;
use crate::row::tools::argument;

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
        "self / waiting",
    ]
    .map(Arc::from)
});

#[cfg(test)]
mod tests;

/// Classification that cannot be recovered from a truncated Chart label.
/// Plain nodes reuse their span kind and label; only tool operations retain
/// another label. This metadata exists only in watched session timelines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum GraphMeta {
    #[default]
    Span,
    Command(Arc<str>),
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
            "shell" => Self::Command(shell_key(call, hint)),
            "read_file" | "edit_file" | "write_file" => Self::Files(clipped_hint()),
            "glob_files" | "grep_files" => Self::Search(clipped_hint()),
            "subagent" => Self::Subagent(clipped_hint()),
            _ => Self::Tool(shown_name.into()),
        }
    }

    fn keys(&self, span: &Span) -> (GraphKey, Option<&Arc<str>>) {
        let (label, operation) = match self {
            Self::Command(label) => (&LABELS[0], Some(label)),
            Self::Files(label) => (&LABELS[1], Some(label)),
            Self::Search(label) => (&LABELS[2], Some(label)),
            Self::Subagent(label) => (&LABELS[3], Some(label)),
            Self::Tool(label) => (&LABELS[4], Some(label)),
            Self::Span => (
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
            },
            operation.filter(|s| !s.is_empty()),
        )
    }

    /// The retained operation label, if classification needs one.
    #[cfg(any(test, feature = "perf"))]
    pub(crate) fn operation(&self) -> Option<&Arc<str>> {
        match self {
            Self::Span => None,
            Self::Command(s)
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
}

/// Aggregate and inclusive milliseconds. Children are sorted stably by
/// descending aggregate duration; equal durations retain source order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphFrame {
    pub key: GraphKey,
    pub aggregate_ms: i64,
    pub inclusive_ms: i64,
    pub children: Vec<GraphFrame>,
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
    let children: FxHashMap<_, _> = children
        .iter()
        .map(|c| ((c.key.machine.as_ref(), c.key.id.as_ref()), c.timeline))
        .collect();
    let context = Context {
        machine: &root_key.machine,
        children,
        as_of,
    };
    let mut output = Builder::new(GraphKey {
        kind: None,
        label: "session".into(),
    });
    let range = range.unwrap_or((i64::MIN, i64::MAX));
    for turn in &root.turns {
        let Some(head) = turn.nodes.first() else {
            continue;
        };
        let Some(clip) = clipped(&head.span, range, as_of) else {
            continue;
        };
        let mut frame = Builder::new(GraphKey {
            kind: Some(Kind::Turn),
            label: Arc::clone(&head.span.label),
        });
        frame.inclusive_ms = duration(clip);
        context.add(&mut frame, &turn.nodes[1..], clip, true, &mut Vec::new());
        frame.aggregate_ms = frame.child_sum();
        if frame.aggregate_ms > 0 || !frame.children.is_empty() {
            output.merge(frame);
        }
    }
    output.aggregate_ms = output.child_sum();
    output.inclusive_ms = output
        .children
        .iter()
        .fold(0i64, |sum, c| sum.saturating_add(c.inclusive_ms));
    output.finish()
}

struct Context<'a> {
    machine: &'a str,
    children: FxHashMap<(&'a str, &'a str), &'a SessionTimeline>,
    as_of: i64,
}

impl Context<'_> {
    // nodes are the existing depth-1/2 pre-order, not an arbitrary source tree.
    // coverage returns immediate invocation intervals, flattening child turns.
    fn add(
        &self,
        parent: &mut Builder,
        nodes: &[Node],
        range: (i64, i64),
        external: bool,
        coverage: &mut Vec<(i64, i64)>,
    ) {
        let mut at = 0;
        while let Some(node) = nodes.get(at) {
            let mut end = at + 1;
            while nodes.get(end).is_some_and(|child| child.depth > node.depth) {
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
                self.add(parent, descendants, clip, external, coverage);
                continue;
            }
            coverage.push(clip);
            let (group_key, operation) = node.graph.keys(&node.span);
            let mut leaf = Builder::new(GraphKey {
                kind: group_key.kind,
                label: operation
                    .cloned()
                    .unwrap_or_else(|| Arc::clone(&group_key.label)),
            });
            leaf.aggregate_ms = duration(clip);
            leaf.inclusive_ms = duration(clip);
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
            self.add(&mut leaf, descendants, clip, external, &mut covered);
            if let Some(child) = child {
                for turn in &child.turns {
                    let Some(head) = turn.nodes.first() else {
                        continue;
                    };
                    if let Some(clip) = clipped(&head.span, clip, self.as_of) {
                        self.add(&mut leaf, &turn.nodes[1..], clip, false, &mut covered);
                    }
                }
            }
            if has_children {
                let own = duration(clip).saturating_sub(union(&mut covered));
                if own > 0 {
                    let mut waiting = Builder::new(GraphKey {
                        kind: group_key.kind,
                        label: Arc::clone(&LABELS[8]),
                    });
                    waiting.aggregate_ms = own;
                    waiting.inclusive_ms = own;
                    leaf.merge(waiting);
                }
            }
            leaf.aggregate_ms = leaf.aggregate_ms.max(leaf.child_sum());
            let group = if operation.is_some() {
                let mut group = Builder::new(group_key);
                group.aggregate_ms = leaf.aggregate_ms;
                group.inclusive_ms = leaf.inclusive_ms;
                group.merge(leaf);
                group
            } else {
                leaf
            };
            parent.merge(group);
        }
    }
}

struct Builder {
    key: GraphKey,
    aggregate_ms: i64,
    inclusive_ms: i64,
    children: Vec<Builder>,
    index: FxHashMap<GraphKey, usize>,
}

impl Builder {
    fn new(key: GraphKey) -> Self {
        Self {
            key,
            aggregate_ms: 0,
            inclusive_ms: 0,
            children: Vec::new(),
            index: FxHashMap::default(),
        }
    }

    fn merge(&mut self, other: Self) {
        if let Some(&at) = self.index.get(&other.key) {
            let same = &mut self.children[at];
            same.aggregate_ms = same.aggregate_ms.saturating_add(other.aggregate_ms);
            same.inclusive_ms = same.inclusive_ms.saturating_add(other.inclusive_ms);
            for child in other.children {
                same.merge(child);
            }
        } else {
            self.index.insert(other.key.clone(), self.children.len());
            self.children.push(other);
        }
    }

    fn child_sum(&self) -> i64 {
        self.children
            .iter()
            .fold(0i64, |sum, child| sum.saturating_add(child.aggregate_ms))
    }

    fn finish(mut self) -> GraphFrame {
        self.children
            .sort_by_key(|child| Reverse(child.aggregate_ms));
        GraphFrame {
            key: self.key,
            aggregate_ms: self.aggregate_ms,
            inclusive_ms: self.inclusive_ms,
            children: self.children.into_iter().map(Self::finish).collect(),
        }
    }
}

fn clipped(span: &Span, range: (i64, i64), as_of: i64) -> Option<(i64, i64)> {
    let clip = (span.start.max(range.0), span.end_at(as_of).min(range.1));
    (clip.1 > clip.0).then_some(clip)
}

fn duration(clip: (i64, i64)) -> i64 {
    clip.1.saturating_sub(clip.0)
}

fn union(spans: &mut [(i64, i64)]) -> i64 {
    spans.sort_unstable();
    let mut end = i64::MIN;
    spans.iter().fold(0i64, |sum, &(start, stop)| {
        let added = stop.saturating_sub(start.max(end)).max(0);
        end = end.max(stop);
        sum.saturating_add(added)
    })
}
