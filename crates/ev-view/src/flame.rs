//! Where a session's time went, as spans to draw: a flame chart laid out
//! in time, turn over step over the steps of subagents, and a flame graph
//! that adds the same time up by what ran. Building them does no drawing,
//! so it is tested here and cached by the view.

use std::collections::HashMap;
use std::rc::Rc;

use ev_protocol::{
    Entry, Item, ModelCall, StepKind, Time, ToolCallItem, Transcript, Turn, TurnStep as Step,
};

#[cfg(test)]
mod depth_tests;
mod processes;

use crate::theme;
use crate::tools;

/// Gaps between turns longer than this fold into a narrow break.
pub const IDLE_MS: i64 = 60_000;
/// The share of the busy time that all breaks take together, at most.
const BREAKS_SHARE: f64 = 0.3;
/// The share one break takes, at most.
const BREAK_SHARE: f64 = 0.06;
/// The most characters of a label.
const LABEL_CHARS: usize = 80;

/// What a span stands for; it picks the color.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Session,
    Turn,
    Model,
    Tool,
    Subagent,
    Approval,
    Queued,
    Compact,
    Phase,
    Process,
    Observation,
    ProcessStart,
    ProcessExit,
    ProcessStop,
    ProcessLost,
}

/// The children of subagent calls the view follows, by entry and item.
pub type Children<'a> = HashMap<(usize, usize), &'a Transcript>;

/// A span of the flame chart. Times are on the chart's axis, in
/// milliseconds where turns run and less where the session was idle.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub id: Identity,
    pub row: usize,
    pub start: f64,
    pub end: f64,
    pub kind: Kind,
    pub label: Rc<str>,
    /// What the line under the chart says while the pointer is over it.
    pub detail: Detail,
    /// The call in this session's transcript that it stands for.
    pub target: Option<(usize, usize)>,
    pub call: Option<ModelCall>,
}

/// Stable across geometry rebuilds, graph sorting and child updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    pub owner: Option<(usize, usize)>,
    /// Native lifecycle ids reserve a u64 shell number, even before a call resolves.
    pub process: Option<u64>,
    /// Ordinal within one marker kind, stable as other lifecycle phases arrive.
    pub marker: Option<usize>,
    pub item: Option<(usize, usize)>,
    pub start: i64,
    pub kind: Kind,
}

/// A selection in real time; never compressed-axis coordinates.
pub type Range = (i64, i64);

/// What the line under the chart says of a span, kept as what it needs,
/// so that only the span under the pointer makes its text.
#[derive(Debug, Clone, PartialEq)]
pub enum Detail {
    Text(Rc<str>),
    Turn {
        number: usize,
        ms: i64,
        status: String,
        tokens: Option<i64>,
    },
    Model {
        ms: i64,
    },
    Queued {
        ms: i64,
    },
    /// A tool call: item `at` of a turn in the transcript, or in the
    /// child of the call `within`.
    Tool {
        ms: i64,
        at: (usize, usize),
        within: Option<(usize, usize)>,
    },
}

impl Span {
    /// The text of the line under the chart while the pointer is over
    /// the span, from the transcript `t` it was built from.
    pub fn detail(&self, t: &Transcript, children: &Children) -> String {
        match &self.detail {
            Detail::Text(text) => text.to_string(),
            Detail::Turn {
                number,
                ms,
                status,
                tokens,
            } => {
                let tokens = tokens
                    .map(|n| format!(" · {} tokens", theme::tokens(n)))
                    .unwrap_or_default();
                format!(
                    "Turn {number} · {} · {status}{tokens} · {}",
                    theme::duration(*ms),
                    self.label
                )
            }
            Detail::Model { ms } => {
                let detail = model_detail(&self.label, *ms, self.call.as_ref());
                if self.call.is_some() {
                    format!("{detail} · whole-call usage")
                } else {
                    format!("{detail} · inferred from transcript timing")
                }
            }
            Detail::Queued { ms } => format!(
                "queued · {} · {} behind the calls before it",
                self.label,
                theme::duration(*ms)
            ),
            Detail::Tool { ms, at, within } => {
                let t = match within {
                    Some(call) => children.get(call).copied(),
                    None => Some(t),
                };
                let tool = t.and_then(|t| match t.entries.get(at.0) {
                    Some(Entry::Turn(turn)) => {
                        tool_at(turn, Some(at.1)).map(|tool| (tool, &t.state.session.cwd))
                    }
                    _ => None,
                });
                tool.map_or_else(
                    || self.label.to_string(),
                    |(tool, cwd)| tool_detail(tool, *ms, cwd),
                )
            }
        }
    }
}

/// A stretch of idle time between turns, folded on the axis.
#[derive(Debug, Clone, PartialEq)]
pub struct Break {
    pub start: f64,
    pub end: f64,
    pub label: String,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Chart {
    pub spans: Vec<Span>,
    /// Span indexes by row, ordered by start; spans of a row never overlap.
    pub rows: Vec<Vec<usize>>,
    pub breaks: Vec<Break>,
    /// The length of the axis.
    pub length: f64,
    /// The real start and end of each span, in milliseconds, to place it
    /// again on another axis.
    times: Vec<(i64, i64)>,
    axis: Axis,
    pub markers: Vec<Marker>,
    pub process_heading: Option<usize>,
    relationships: Vec<Relationship>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Marker {
    pub row: usize,
    pub at: f64,
    pub id: Identity,
    pub detail: String,
    pub target: Option<(usize, usize)>,
    pub failed: bool,
}

#[derive(Debug, Clone, PartialEq)]
struct Relationship {
    session: String,
    call_id: String,
    members: Vec<Identity>,
}

impl Chart {
    pub fn related_to(&self, id: Identity) -> &[Identity] {
        self.relationships
            .iter()
            .find(|g| g.members.contains(&id))
            .map_or(&[], |g| g.members.as_slice())
    }

    #[cfg(test)]
    pub fn related(&self, a: Identity, b: Identity) -> bool {
        a != b && self.related_to(a).contains(&b)
    }

    pub fn at_time(&self, time: i64) -> f64 {
        self.axis.at_ms(time, &mut 0)
    }

    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub fn time_at(&self, position: f64) -> i64 {
        let at = position.clamp(0., self.length);
        let i = self
            .axis
            .pieces
            .partition_point(|&(from, to, start, scale)| start + (to - from) as f64 * scale < at);
        let Some(&(from, to, start, scale)) = self.axis.pieces.get(i) else {
            return self.range().1;
        };
        (from + ((at - start) / scale).round() as i64).clamp(from, to)
    }

    pub fn range(&self) -> Range {
        (
            self.axis.pieces.first().map_or(0, |p| p.0),
            self.axis.pieces.last().map_or(1, |p| p.1),
        )
    }

    pub fn interval(&self, index: usize) -> Range {
        self.times[index]
    }
}

/// A frame of the flame graph: the time of everything under it.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub label: String,
    pub kind: Kind,
    pub ms: i64,
    /// Sum of inclusive invocation durations, distinct from aggregate work.
    pub inclusive_ms: i64,
    /// Ordered by time, longest first.
    pub children: Vec<Frame>,
}

/// Everything the panel draws, built once per change of the transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub chart: Chart,
    pub graph: Frame,
    pub summary: String,
    /// Finished turns left out because the build ran out of time; a later
    /// build lays them out.
    pub pending: usize,
}

/// Builds the chart and the graph both.
#[cfg(test)]
pub fn build(t: &Transcript, children: &Children, now: Time) -> Model {
    let memo = &mut Memo::default();
    build_with(t, children, now, memo, true)
}

/// What `build_with` keeps of finished turns between builds. A finished
/// turn never changes, so its steps are laid out once; it is laid out
/// again only when the children the view follows under it change. Start
/// a new memo when the transcript starts over.
#[derive(Default)]
pub struct Memo {
    cwd: String,
    details: Option<bool>,
    turns: HashMap<usize, (u64, Rc<Laid>)>,
    /// The leading finished turns placed on the last chart.
    placed: Vec<Placed>,
    /// The last chart model, whose spans the next build reuses.
    spare: Option<Rc<Model>>,
}

impl Memo {
    /// Hands back a chart model that `build_with` made, so that the next
    /// build places only the turns that changed and moves the others to
    /// the new axis. A model still shared is dropped.
    pub fn recycle(&mut self, model: Rc<Model>) {
        self.spare = Some(model);
    }
}

/// A finished turn placed on the chart, and the chart's spans and rows
/// up to and including it.
struct Placed {
    laid: Rc<Laid>,
    spans: usize,
    rows: Vec<usize>,
}

/// A turn laid out for the chart, the graph and the busy times.
struct Laid {
    finished: bool,
    node: Node,
    /// The turn in the flame graph, made when the graph first shows.
    frame: std::cell::OnceCell<Frame>,
    /// The turn's spans merged as the axis merges them, made once: every
    /// event builds the axis again, and a finished turn's spans hold.
    spans: std::cell::OnceCell<Vec<Range>>,
    /// Turns never overlap, so the session's busy time is the sum of its
    /// turns'.
    busy: Busy,
    work: Vec<(Work, Time, Time)>,
}

/// Builds the model, reusing the finished turns that `memo` holds, so
/// that an event costs the turns that run, not the whole session. It
/// builds the flame graph when `graph` is set and the chart otherwise,
/// since the panel shows one of them.
#[cfg(any(test, feature = "perf"))]
pub fn build_with(
    t: &Transcript,
    children: &Children,
    now: Time,
    memo: &mut Memo,
    graph: bool,
) -> Model {
    build_within(t, children, now, memo, graph, None)
}

/// Builds as `build_with` does, but once `budget` has passed it lays out
/// no more finished turns that the memo lacks, and counts them in
/// `pending`: the view builds again on the next frame, so that opening
/// the timeline of a long session never holds a frame for long.
#[cfg(any(test, feature = "perf"))]
pub fn build_within(
    t: &Transcript,
    children: &Children,
    now: Time,
    memo: &mut Memo,
    graph: bool,
    budget: Option<std::time::Duration>,
) -> Model {
    build_selected(t, children, now, memo, graph, budget, None)
}

#[cfg(any(test, feature = "perf"))]
pub fn build_selected(
    t: &Transcript,
    children: &Children,
    now: Time,
    memo: &mut Memo,
    graph: bool,
    budget: Option<std::time::Duration>,
    selected: Option<Range>,
) -> Model {
    build_presentation(t, children, now, memo, graph, budget, selected, true)
}

/// The axis of every turn's spans and every process. Merging a turn's
/// spans first, once per turn, leaves it as merging them all.
fn presentation_axis(turns: &[Rc<Laid>], processes: &[processes::Process]) -> Axis {
    let mut intervals = Vec::new();
    for laid in turns {
        intervals.extend_from_slice(laid.spans.get_or_init(|| {
            let mut spans = Vec::new();
            bounds(&laid.node, &mut spans);
            merge_busy(spans)
        }));
    }
    intervals.extend(processes::intervals(processes));
    Axis::new(intervals)
}

fn bounds(node: &Node, intervals: &mut Vec<Range>) {
    intervals.push((ms(node.start), ms(node.end)));
    for child in &node.children {
        bounds(child, intervals);
    }
}

#[allow(clippy::too_many_arguments)]
pub fn build_presentation(
    t: &Transcript,
    children: &Children,
    now: Time,
    memo: &mut Memo,
    graph: bool,
    budget: Option<std::time::Duration>,
    selected: Option<Range>,
    details: bool,
) -> Model {
    let cwd = &t.state.session.cwd;
    if memo.cwd != *cwd {
        *memo = Memo {
            cwd: cwd.clone(),
            ..Memo::default()
        };
    }
    if memo.details != Some(details) {
        memo.placed.clear();
        memo.spare = None;
        memo.details = Some(details);
    }
    let start = std::time::Instant::now();
    let stamps = stamps(children);
    let mut turns = Vec::new();
    let mut pending = 0;
    let mut number = 0;
    // each build lays out one turn at least, so that builds catch up.
    let mut laid_any = false;
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        number += 1;
        let stamp = stamps.get(&entry).copied().unwrap_or(0);
        let laid = match memo.turns.get(&entry) {
            Some((s, laid)) if turn.end.is_some() && *s == stamp => Rc::clone(laid),
            _ if turn.end.is_some() && laid_any && budget.is_some_and(|b| start.elapsed() > b) => {
                pending += 1;
                continue;
            }
            _ => {
                let mut laid = lay(t, turn, entry, number, children, now);
                laid.finished = turn.end.is_some();
                laid_any |= laid.finished;
                let laid = Rc::new(laid);
                if turn.end.is_some() {
                    memo.turns.insert(entry, (stamp, Rc::clone(&laid)));
                }
                laid
            }
        };
        if graph && selected.is_none() {
            laid.frame
                .get_or_init(|| turn_frame(&laid.node, None, t, children));
        }
        turns.push(laid);
    }
    let summary = if let Some(range) = selected {
        selected_summary(&turns, range)
    } else {
        summary(t, &turns)
    };
    let graph = if graph {
        graph_of(&turns, selected, t, children)
    } else {
        Frame::new("session", Kind::Session)
    };
    let processes = processes::collect(t, children);
    let axis = presentation_axis(&turns, &processes);
    let (mut chart, kept) = reuse(memo, &turns, &axis);
    chart.length = axis.length;
    chart.breaks = axis.breaks();
    chart.axis = axis.clone();
    chart.markers.clear();
    chart.relationships.clear();
    chart.process_heading = None;
    let mut frontier: Vec<f64> = chart
        .rows
        .iter()
        .map(|row| row.last().map_or(f64::MIN, |&i| chart.spans[i].end))
        .collect();
    for (k, laid) in turns.iter().enumerate().skip(kept) {
        place(&mut chart, &mut frontier, &axis, &laid.node, 0, details);
        if laid.finished && memo.placed.len() == k {
            memo.placed.push(Placed {
                laid: Rc::clone(laid),
                spans: chart.spans.len(),
                rows: chart.rows.iter().map(Vec::len).collect(),
            });
        }
    }
    processes::append(&mut chart, processes);
    for row in &mut chart.rows {
        row.sort_by(|&a, &b| {
            chart.spans[a]
                .start
                .total_cmp(&chart.spans[b].start)
                .then(a.cmp(&b))
        });
    }
    Model {
        chart,
        graph,
        summary,
        pending,
    }
}

/// The chart of the recycled model cut back to the leading turns that it
/// placed and that did not change, moved to `axis`, and how many turns
/// that is; else an empty chart.
fn reuse(memo: &mut Memo, turns: &[Rc<Laid>], axis: &Axis) -> (Chart, usize) {
    let spare = memo.spare.take().and_then(|m| Rc::try_unwrap(m).ok());
    let kept = memo
        .placed
        .iter()
        .zip(turns)
        .take_while(|(p, laid)| Rc::ptr_eq(&p.laid, laid))
        .count();
    memo.placed.truncate(kept);
    let chart = spare
        .map(|m| m.chart)
        .zip(memo.placed.last())
        .filter(|(chart, last)| chart.spans.len() >= last.spans);
    let Some((mut chart, last)) = chart else {
        memo.placed.clear();
        return (Chart::default(), 0);
    };
    chart.spans.truncate(last.spans);
    chart.times.truncate(last.spans);
    chart.rows.truncate(last.rows.len());
    for (row, &len) in chart.rows.iter_mut().zip(&last.rows) {
        row.truncate(len);
    }
    let mut hint = 0;
    for (span, &(from, to)) in chart.spans.iter_mut().zip(&chart.times) {
        span.start = axis.at_ms(from, &mut hint);
        span.end = axis.at_ms(to, &mut hint).max(span.start);
    }
    (chart, kept)
}

/// Changes whenever a child the view follows under a turn changes, by the
/// entry of the turn. A sum, since the map has no order.
fn stamps(children: &Children) -> HashMap<usize, u64> {
    let mut stamps = HashMap::new();
    for (&(entry, item), child) in children {
        let one = (item as u64 + 1) << 40 ^ child.state.last_seq << 8 ^ child.entries.len() as u64;
        let stamp: &mut u64 = stamps.entry(entry).or_default();
        *stamp = stamp.wrapping_add(one);
    }
    stamps
}

/// Lays a turn out from one pass over its steps.
fn lay(
    t: &Transcript,
    turn: &Turn,
    entry: usize,
    number: usize,
    children: &Children,
    now: Time,
) -> Laid {
    let steps = turn.steps(now);
    let work: Vec<_> = steps
        .iter()
        .filter_map(|step| busy_kind(turn, step).map(|kind| (kind, step.start, step.end)))
        .collect();
    let busy = busy_of(work.iter().copied());
    Laid {
        finished: false,
        node: turn_node(t, turn, (entry, number), &steps, Some(children), None, now),
        frame: std::cell::OnceCell::new(),
        spans: std::cell::OnceCell::new(),
        busy,
        work,
    }
}

/// A span in real time, before it is placed.
#[derive(Debug, Clone)]
struct Node {
    id: Identity,
    start: Time,
    end: Time,
    kind: Kind,
    label: Rc<str>,
    detail: Detail,
    target: Option<(usize, usize)>,
    call: Option<ModelCall>,
    children: Vec<Node>,
}

/// The turns of a child session `t`, the child of the call `within`,
/// with their steps; its own subagent calls do not nest further.
fn turn_nodes(t: &Transcript, within: (usize, usize), now: Time) -> Vec<Node> {
    t.entries
        .iter()
        .enumerate()
        .filter_map(|(entry, e)| match e {
            Entry::Turn(turn) => Some((entry, turn)),
            Entry::Note(_) | Entry::Setup(_) => None,
        })
        .enumerate()
        .map(|(i, (entry, turn))| {
            let steps = turn.steps(now);
            turn_node(t, turn, (entry, i + 1), &steps, None, Some(within), now)
        })
        .collect()
}

/// The node of the turn at `entry`, the `number`th, over its steps; a
/// turn of the child of the call `within`.
fn turn_node(
    t: &Transcript,
    turn: &Turn,
    (entry, number): (usize, usize),
    steps: &[Step],
    children: Option<&Children>,
    within: Option<(usize, usize)>,
    now: Time,
) -> Node {
    let end = turn.end_time(now);
    let status = turn
        .end
        .as_ref()
        .map_or("running", |(_, end)| end.status.as_str());
    Node {
        id: Identity {
            process: None,
            marker: None,
            owner: within,
            item: None,
            start: ms(turn.start),
            kind: Kind::Turn,
        },
        start: turn.start,
        end,
        kind: Kind::Turn,
        detail: Detail::Turn {
            number,
            ms: (end - turn.start).num_milliseconds(),
            status: status.to_string(),
            tokens: turn.end.as_ref().map(|(_, end)| end.usage.total()),
        },
        label: prompt(turn).into(),
        target: within
            .is_none()
            .then(|| turn.items.first().map(|_| (entry, 0)))
            .flatten(),
        call: None,
        children: nested_nodes(t, turn, entry, steps, children, within, now),
    }
}

/// Resolves approval items through their tool before looking up code-mode ownership.
fn nested_nodes(
    t: &Transcript,
    turn: &Turn,
    entry: usize,
    steps: &[Step],
    children: Option<&Children>,
    within: Option<(usize, usize)>,
    now: Time,
) -> Vec<Node> {
    let nodes: Vec<_> = steps
        .iter()
        .map(|step| {
            let mut node = step_node(
                turn,
                entry,
                step,
                (children, within),
                now,
                &t.state.session.cwd,
            );
            if step.kind == StepKind::Model {
                node.label = t.turn_model(entry).unwrap_or("model").into();
            }
            node
        })
        .collect();
    // most turns contain no code-mode children; ownership maps are only needed
    // when the fold actually recorded a nested call in this turn.
    if !steps.iter().any(|step| {
        step.item
            .is_some_and(|item| t.parent(entry, item).is_some())
    }) {
        return nodes;
    }
    let calls: HashMap<_, _> = turn
        .items
        .iter()
        .enumerate()
        .filter_map(|(i, item)| {
            if let Item::Tool(tool) = item {
                Some((tool.call.id.as_str(), i))
            } else {
                None
            }
        })
        .collect();
    let runs: HashMap<_, _> = steps
        .iter()
        .enumerate()
        .filter_map(|(i, step)| {
            (step.kind == StepKind::Tool)
                .then_some(step.item.map(|item| (item, i)))
                .flatten()
        })
        .collect();
    let mut nodes: Vec<_> = nodes.into_iter().map(Some).collect();
    for (i, step) in steps.iter().enumerate() {
        let item = match step.item.and_then(|at| turn.items.get(at)) {
            Some(Item::Approval { approval, .. }) => calls.get(approval.call_id.as_str()).copied(),
            Some(Item::Tool(_)) => step.item,
            _ => None,
        };
        let parent = item
            .and_then(|at| t.parent(entry, at))
            .and_then(|id| calls.get(id))
            .and_then(|at| runs.get(at))
            .copied();
        if let Some(parent) = parent.filter(|&p| p != i)
            && let Some(node) = nodes[i].take()
        {
            if let Some(outer) = nodes[parent].as_mut() {
                outer.children.push(node);
            } else {
                nodes[i] = Some(node);
            }
        }
    }
    let mut nodes: Vec<_> = nodes.into_iter().flatten().collect();
    for node in &mut nodes {
        node.children.sort_by_key(|n| n.start);
        if node.kind == Kind::Tool
            && tool_at(turn, node.id.item.map(|(_, item)| item))
                .is_some_and(|tool| tool.call.name == "codemode")
        {
            let count = node
                .children
                .iter()
                .filter(|n| n.kind == Kind::Tool)
                .count();
            node.label = format!("codemode · {count} nested calls").into();
        }
    }
    nodes
}

fn prompt(turn: &Turn) -> String {
    let text = turn.items.iter().find_map(|item| match item {
        Item::User { text, .. } => Some(text.as_str()),
        _ => None,
    });
    ev_protocol::title(text.unwrap_or("(no prompt)"))
        .chars()
        .take(LABEL_CHARS)
        .collect()
}

fn tool_at(turn: &Turn, item: Option<usize>) -> Option<&ToolCallItem> {
    match turn.items.get(item?) {
        Some(Item::Tool(tool)) => Some(tool),
        _ => None,
    }
}

fn step_node(
    turn: &Turn,
    entry: usize,
    step: &Step,
    (children, within): (Option<&Children>, Option<(usize, usize)>),
    now: Time,
    cwd: &str,
) -> Node {
    let ms = step.ms();
    let mut node = Node {
        id: Identity {
            process: None,
            marker: None,
            owner: within,
            item: step.item.map(|i| (entry, i)),
            start: self::ms(step.start),
            kind: Kind::Model,
        },
        start: step.start,
        end: step.end,
        kind: Kind::Model,
        label: "".into(),
        detail: Detail::Text("".into()),
        target: if within.is_none() {
            step.item.map(|i| (entry, i))
        } else {
            None
        },
        call: step.call,
        children: Vec::new(),
    };
    match step.kind {
        StepKind::Model => {
            node.detail = Detail::Model { ms };
            node.target = if within.is_none() {
                step.item.map(|i| (entry, i))
            } else {
                None
            };
            node.children = phases(&node);
        }
        StepKind::Compact => {
            node.kind = Kind::Compact;
            node.label = "compaction".into();
            node.detail = Detail::Text(compact_detail(turn, step, ms).into());
        }
        StepKind::Approval => {
            node.kind = Kind::Approval;
            node.label = "approval".into();
            node.detail = Detail::Text(approval_detail(turn, step, ms).into());
        }
        StepKind::Queued | StepKind::Tool => {
            let Some(tool) = tool_at(turn, step.item) else {
                return node;
            };
            let target = step.item.map(|item| (entry, item));
            node.target = children.and(target);
            let name = if tools::is_mcp(&tool.call) {
                tools::verb(&tool.call.name)
            } else {
                &tool.call.name
            };
            node.label = format!("{name} {}", tools::display_hint_in(tool, cwd)).into();
            if step.kind == StepKind::Queued {
                node.kind = Kind::Queued;
                node.detail = Detail::Queued { ms };
                node.id.kind = node.kind;
                return node;
            }
            node.kind = if tool.child.is_some() {
                Kind::Subagent
            } else {
                Kind::Tool
            };
            if let Some(at) = target {
                node.detail = Detail::Tool { ms, at, within };
            }
            if let (Some(children), Some(target)) = (children, target)
                && let Some(child) = children.get(&target)
            {
                node.children = turn_nodes(child, target, now);
            }
        }
    }
    node.id.kind = node.kind;
    node
}

fn phases(node: &Node) -> Vec<Node> {
    let Some(call) = node
        .call
        .filter(|c| c.first_output_ms > 0 && c.first_output_ms < c.duration_ms)
    else {
        return Vec::new();
    };
    let middle = call.start + chrono::Duration::milliseconds(call.first_output_ms);
    [
        ("before first output", node.start, middle),
        ("streaming", middle, node.end),
    ]
    .into_iter()
    .map(|(label, start, end)| {
        let mut phase = node.clone();
        phase.start = start;
        phase.end = end;
        phase.kind = Kind::Phase;
        phase.id.kind = Kind::Phase;
        phase.id.start = ms(start);
        phase.label = label.into();
        phase.call = None;
        phase.children.clear();
        phase.detail = Detail::Text(
            format!(
                "{label} · {} · measured first-output boundary",
                theme::duration((end - start).num_milliseconds())
            )
            .into(),
        );
        phase
    })
    .collect()
}

fn model_detail(what: &str, ms: i64, call: Option<&ModelCall>) -> String {
    let mut parts = vec![what.to_string(), theme::duration(ms)];
    if let Some(call) = call {
        if call.first_output_ms > 0 {
            parts.push(format!(
                "first output {}",
                theme::duration(call.first_output_ms)
            ));
        }
        let u = call.usage;
        let cached = if u.cached_input_tokens > 0 {
            format!(" ({} cached)", theme::tokens(u.cached_input_tokens))
        } else {
            String::new()
        };
        parts.push(format!("{} in{cached}", theme::tokens(u.input_tokens)));
        let reasoning = if u.reasoning_tokens > 0 {
            format!(" ({} reasoning)", theme::tokens(u.reasoning_tokens))
        } else {
            String::new()
        };
        parts.push(format!("{} out{reasoning}", theme::tokens(u.output_tokens)));
        parts.extend(theme::cost(u.cost_usd));
        if call.retries > 0 {
            parts.push(format!(
                "{} after {} {}",
                if call.retries == 1 {
                    "retried"
                } else {
                    "retries"
                },
                theme::duration(call.retry_wait_ms),
                if call.retries == 1 {
                    "wait".to_string()
                } else {
                    format!("of waits, {} tries", call.retries + 1)
                }
            ));
        }
    }
    parts.join(" · ")
}

fn compact_detail(turn: &Turn, step: &Step, ms: i64) -> String {
    let tokens = match step.item.and_then(|i| turn.items.get(i)) {
        Some(Item::Note(ev_protocol::Note::Compact {
            tokens: (before, after),
            ..
        })) if *before > 0 => format!(
            " · context {} to {} tokens",
            theme::tokens(i64::try_from(*before).unwrap_or(i64::MAX)),
            theme::tokens(i64::try_from(*after).unwrap_or(i64::MAX))
        ),
        _ => String::new(),
    };
    format!(
        "{}{tokens}",
        model_detail("compaction", ms, step.call.as_ref())
    )
}

fn approval_detail(turn: &Turn, step: &Step, ms: i64) -> String {
    let Some(Item::Approval {
        approval, decision, ..
    }) = step.item.and_then(|i| turn.items.get(i))
    else {
        return format!("waiting on approval · {}", theme::duration(ms));
    };
    let outcome = match decision {
        Some(d) if d.approved => "approved".to_string(),
        Some(d) if !d.reason.is_empty() => d.reason.clone(),
        Some(_) => "denied".into(),
        None => "waiting".into(),
    };
    format!(
        "waiting on approval · {} · {} · {} · {outcome}",
        crate::cards::approval_label(turn, approval).unwrap_or_else(|| approval.tool.clone()),
        approval.effect,
        theme::duration(ms)
    )
}

fn tool_detail(tool: &ToolCallItem, ms: i64, cwd: &str) -> String {
    let result = tool.result.as_ref();
    let mut parts = vec![
        tools::display_name(tool),
        tools::display_hint_in(tool, cwd),
        theme::duration(ms),
        tools::status(&tool.call, result).label(),
    ];
    if let Some(shell) = result
        .and_then(|r| r.facts.as_deref())
        .and_then(|f| f.shell.as_ref())
        && let Some(code) = shell.exit_code
    {
        parts.push(format!("exit {code}"));
        parts.push(format!(
            "{} output {}",
            shell.output_lines,
            if shell.output_lines == 1 {
                "line"
            } else {
                "lines"
            }
        ));
    }
    parts.extend(
        tools::details(&tool.call, result)
            .into_iter()
            .map(|(text, _)| text),
    );
    if let Some(facts) = result.and_then(|r| r.facts.as_deref()) {
        if let Some(tests) = &facts.tests {
            parts.push(format!(
                "{} tests: {} passed, {} failed, {} skipped",
                tests.totals.tests, tests.totals.passed, tests.totals.failed, tests.totals.skipped
            ));
            for case in tests
                .files
                .iter()
                .flat_map(|f| &f.cases)
                .filter(|c| c.failed())
                .take(3)
            {
                parts.push(format!("{}: {}", case.name, case.message));
            }
        }
        if let Some(diff) = &facts.diff {
            parts.push(format!(
                "{} diff {}{}",
                diff.hunks.len(),
                if diff.hunks.len() == 1 {
                    "hunk"
                } else {
                    "hunks"
                },
                if diff.more > 0 { " (more omitted)" } else { "" }
            ));
        }
    }
    parts.retain(|p| !p.is_empty());
    parts.dedup();
    parts.join(" · ")
}

/// Maps real time onto the chart: turns run at one millisecond per
/// millisecond, and long gaps between them fold into short breaks.
#[derive(Debug, Clone, Default, PartialEq)]
struct Axis {
    /// Real start and end in milliseconds, axis start, and scale.
    pieces: Vec<(i64, i64, f64, f64)>,
    idle: Vec<(f64, f64, i64)>,
    length: f64,
}

/// `intervals` sorted and joined where less than [`IDLE_MS`] apart, as
/// the axis shows them.
fn merge_busy(mut intervals: Vec<Range>) -> Vec<Range> {
    intervals.sort_unstable();
    let mut busy: Vec<Range> = Vec::new();
    for (from, to) in intervals {
        let to = to.max(from.saturating_add(1));
        match busy.last_mut() {
            Some(last) if from <= last.1 + IDLE_MS => last.1 = last.1.max(to),
            _ => busy.push((from, to)),
        }
    }
    busy
}

impl Axis {
    fn new(intervals: impl IntoIterator<Item = Range>) -> Self {
        let busy = merge_busy(intervals.into_iter().collect());
        #[allow(clippy::cast_precision_loss)] // an axis needs no precision
        let total: f64 = busy.iter().map(|(a, b)| (b - a) as f64).sum();
        let gaps = busy.len().saturating_sub(1);
        #[allow(clippy::cast_precision_loss)]
        let width = (total * BREAK_SHARE).min(total * BREAKS_SHARE / gaps.max(1) as f64);
        let mut axis = Self {
            pieces: Vec::new(),
            idle: Vec::new(),
            length: 0.,
        };
        for (i, (from, to)) in busy.iter().enumerate() {
            if i > 0 {
                let gap_from = busy[i - 1].1;
                #[allow(clippy::cast_precision_loss)]
                let scale = width / (from - gap_from) as f64;
                axis.idle
                    .push((axis.length, axis.length + width, from - gap_from));
                axis.pieces.push((gap_from, *from, axis.length, scale));
                axis.length += width;
            }
            axis.pieces.push((*from, *to, axis.length, 1.));
            #[allow(clippy::cast_precision_loss)]
            let len = (to - from) as f64;
            axis.length += len;
        }
        axis.length = axis.length.max(1.);
        axis
    }

    /// Where a time in milliseconds falls on the axis. `hint` is the piece
    /// the last time fell in, which the next most often does.
    fn at_ms(&self, t: i64, hint: &mut usize) -> f64 {
        let Some(first) = self.pieces.first() else {
            return 0.;
        };
        if t <= first.0 {
            return 0.;
        }
        // pieces are in time order: find the first that ends at or after t.
        let fits = |i: usize| {
            self.pieces.get(i).is_some_and(|p| p.1 >= t) && (i == 0 || self.pieces[i - 1].1 < t)
        };
        if !fits(*hint) {
            *hint = self.pieces.partition_point(|&(_, to, _, _)| to < t);
        }
        let i = *hint;
        let Some(&(from, _, start, scale)) = self.pieces.get(i) else {
            return self.length;
        };
        #[allow(clippy::cast_precision_loss)]
        let into = (t - from) as f64;
        start + into * scale
    }

    fn breaks(&self) -> Vec<Break> {
        self.idle
            .iter()
            .map(|&(start, end, real)| Break {
                start,
                end,
                label: idle(real),
            })
            .collect()
    }
}

fn ms(time: Time) -> i64 {
    time.timestamp_millis()
}

/// An idle stretch in the fewest characters: `6m`, `2h 10m`, `3d`.
fn idle(ms: i64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        ..60 => format!("{}m", minutes.max(1)),
        60..1440 if minutes % 60 == 0 => format!("{}h", minutes / 60),
        60..1440 => format!("{}h {}m", minutes / 60, minutes % 60),
        _ => format!("{}d", minutes / 1440),
    }
}

/// Places a node in the first row at or below `row` where it fits, and its
/// children below it. `frontier` holds where each row's last span ends.
fn place(
    chart: &mut Chart,
    frontier: &mut Vec<f64>,
    axis: &Axis,
    node: &Node,
    row: usize,
    details: bool,
) {
    let times = (ms(node.start), ms(node.end));
    let mut hint = 0;
    let (start, end) = (
        axis.at_ms(times.0, &mut hint),
        axis.at_ms(times.1, &mut hint),
    );
    chart.times.push(times);
    let mut at = row;
    while frontier.get(at).is_some_and(|&f| f > start) {
        at += 1;
    }
    if frontier.len() <= at {
        frontier.resize(at + 1, f64::MIN);
        chart.rows.resize(at + 1, Vec::new());
    }
    frontier[at] = end.max(start);
    chart.rows[at].push(chart.spans.len());
    chart.spans.push(Span {
        id: node.id,
        row: at,
        start,
        end: end.max(start),
        kind: node.kind,
        label: node.label.clone(),
        detail: node.detail.clone(),
        target: node.target,
        call: node.call,
    });
    for child in &node.children {
        if !details && node.kind == Kind::Subagent && child.kind == Kind::Turn {
            continue;
        }
        place(chart, frontier, axis, child, at + 1, details);
    }
}

/// The flame graph: session, turn, kind of work, then what ran. Turns of
/// the same prompt merge; an index finds them, since a session may have
/// thousands of turns.
fn graph_of(
    turns: &[Rc<Laid>],
    selected: Option<Range>,
    t: &Transcript,
    children: &Children,
) -> Frame {
    let mut root = Frame::new("session", Kind::Session);
    let mut index: HashMap<(String, Kind), usize> = HashMap::new();
    for laid in turns {
        let selected_frame;
        let frame = if selected.is_some() {
            selected_frame = turn_frame(&laid.node, selected, t, children);
            &selected_frame
        } else {
            laid.frame.get().expect("graph prepared")
        };
        if frame.ms == 0 && frame.children.is_empty() {
            continue;
        }
        let key = (frame.label.clone(), frame.kind);
        if let Some(&i) = index.get(&key) {
            let same = &mut root.children[i];
            same.ms += frame.ms;
            same.inclusive_ms += frame.inclusive_ms;
            for child in &frame.children {
                same.merge(child.clone());
            }
        } else {
            index.insert(key, root.children.len());
            root.children.push(frame.clone());
        }
    }
    root.settle();
    root
}

fn clipped(start: Time, end: Time, selected: Option<Range>) -> (Time, Time) {
    let Some((from, to)) = selected else {
        return (start, end);
    };
    (start.max(time(from)), end.min(time(to)))
}

fn time(ms: i64) -> Time {
    chrono::DateTime::from_timestamp_millis(ms)
        .expect("transcript timestamp")
        .fixed_offset()
}

fn turn_frame(turn: &Node, selected: Option<Range>, t: &Transcript, children: &Children) -> Frame {
    let mut frame = Frame::new(&turn.label, Kind::Turn);
    let (start, end) = clipped(turn.start, turn.end, selected);
    frame.inclusive_ms = (end - start).num_milliseconds().max(0);
    add_nodes(&mut frame, &turn.children, selected, t, children);
    frame
}

fn coverage(nodes: &[Node], selected: Option<Range>, out: &mut Vec<(Time, Time)>) {
    for node in nodes {
        match node.kind {
            Kind::Phase => {}
            Kind::Turn => coverage(&node.children, selected, out),
            _ => {
                let (start, end) = clipped(node.start, node.end, selected);
                if end > start {
                    out.push((start, end));
                }
            }
        }
    }
}

/// Parent coverage is inclusive; descendants are not independent siblings.
fn add_nodes(
    frame: &mut Frame,
    nodes: &[Node],
    selected: Option<Range>,
    t: &Transcript,
    children: &Children,
) {
    for node in nodes {
        if node.kind == Kind::Phase {
            continue;
        }
        if node.kind == Kind::Turn {
            add_nodes(frame, &node.children, selected, t, children);
            continue;
        }
        let (start, end) = clipped(node.start, node.end, selected);
        let duration = (end - start).num_milliseconds().max(0);
        if duration == 0 {
            continue;
        }
        let source = node
            .id
            .owner
            .and_then(|owner| children.get(&owner).copied())
            .unwrap_or(t);
        let tool = node
            .id
            .item
            .and_then(|(entry, item)| match source.entries.get(entry) {
                Some(Entry::Turn(turn)) => tool_at(turn, Some(item)),
                _ => None,
            });
        let (group_name, name) = classify(node.kind, tool, &source.state.session.cwd);
        let mut leaf = Frame::new(&name, node.kind);
        leaf.ms = duration;
        leaf.inclusive_ms = duration;
        if node.children.iter().any(|n| n.kind != Kind::Phase) {
            let range = Some((ms(start), ms(end)));
            add_nodes(&mut leaf, &node.children, range, t, children);
            let mut covered = Vec::new();
            coverage(&node.children, range, &mut covered);
            let own = duration - union_ms(&mut covered);
            if own > 0 {
                let mut own_frame = Frame::new("self / waiting", node.kind);
                own_frame.ms = own;
                own_frame.inclusive_ms = own;
                leaf.children.push(own_frame);
            }
        }
        let mut group = Frame::new(
            if node.kind == Kind::Model {
                &node.label
            } else {
                group_name
            },
            node.kind,
        );
        if name.is_empty() {
            group.ms = leaf.ms;
            group.inclusive_ms = leaf.inclusive_ms;
            group.children = leaf.children;
        } else {
            group.children.push(leaf);
        }
        frame.merge(group);
    }
}

/// Graph labels are prepared only in graph mode, not on every chart update.
fn classify(kind: Kind, tool: Option<&ToolCallItem>, cwd: &str) -> (&'static str, String) {
    match kind {
        Kind::Model => ("model", String::new()),
        Kind::Compact => ("compaction", String::new()),
        Kind::Approval => ("waiting", String::new()),
        Kind::Queued => ("queued", String::new()),
        _ => {
            let Some(tool) = tool else {
                return ("tools", String::new());
            };
            let hint: String = tools::display_hint_in(tool, cwd)
                .chars()
                .take(LABEL_CHARS)
                .collect();
            match tool.call.name.as_str() {
                "shell" => ("command", hint),
                "read_file" | "edit_file" | "write_file" => ("files", hint),
                "glob_files" | "grep_files" => ("search", hint),
                "subagent" => ("subagent", hint),
                _ => ("tools", tools::display_name(tool)),
            }
        }
    }
}

impl Frame {
    fn new(label: &str, kind: Kind) -> Self {
        Self {
            label: label.to_string(),
            kind,
            ms: 0,
            inclusive_ms: 0,
            children: Vec::new(),
        }
    }

    /// Adds `other` as a child, or into the child of the same name.
    fn merge(&mut self, other: Frame) {
        match self
            .children
            .iter_mut()
            .find(|c| c.label == other.label && c.kind == other.kind)
        {
            Some(same) => {
                same.ms += other.ms;
                same.inclusive_ms += other.inclusive_ms;
                for child in other.children {
                    same.merge(child);
                }
            }
            None => self.children.push(other),
        }
    }

    /// Makes each frame as wide as its children, longest first.
    fn settle(&mut self) {
        for child in &mut self.children {
            child.settle();
        }
        if !self.children.is_empty() {
            self.ms = self.ms.max(self.children.iter().map(|c| c.ms).sum());
            if self.inclusive_ms == 0 {
                self.inclusive_ms = self.children.iter().map(|c| c.inclusive_ms).sum();
            }
        }
        self.children.sort_by_key(|c| std::cmp::Reverse(c.ms));
    }
}

/// What a step keeps busy.
#[derive(Debug, Clone, Copy)]
enum Work {
    Model,
    Tools,
    Waiting,
    Subagents,
}

impl Work {
    const ALL: [Work; 4] = [Work::Model, Work::Tools, Work::Waiting, Work::Subagents];

    fn label(self) -> &'static str {
        match self {
            Work::Model => "model",
            Work::Tools => "tools",
            Work::Waiting => "waiting on approval",
            Work::Subagents => "subagents",
        }
    }
}

/// The time of the session's own steps, in all and by `Work`, each
/// counted once where steps overlap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Busy {
    all: i64,
    by: [i64; 4],
}

/// What a step keeps busy, or nothing for time spent queued.
fn busy_kind(turn: &Turn, step: &Step) -> Option<Work> {
    Some(match step.kind {
        StepKind::Model | StepKind::Compact => Work::Model,
        StepKind::Approval => Work::Waiting,
        StepKind::Queued => return None,
        StepKind::Tool if tool_at(turn, step.item).is_some_and(|t| t.child.is_some()) => {
            Work::Subagents
        }
        StepKind::Tool => Work::Tools,
    })
}

fn busy_of(steps: impl Iterator<Item = (Work, Time, Time)>) -> Busy {
    let mut all = Vec::new();
    let mut by: [Vec<(Time, Time)>; 4] = Default::default();
    for (work, start, end) in steps {
        by[work as usize].push((start, end));
        all.push((start, end));
    }
    Busy {
        all: union_ms(&mut all),
        by: by.map(|mut spans| union_ms(&mut spans)),
    }
}

fn union_ms(spans: &mut [(Time, Time)]) -> i64 {
    spans.sort();
    let mut total = 0;
    let mut cursor: Option<Time> = None;
    for &(from, to) in spans.iter() {
        let from = cursor.map_or(from, |c| from.max(c));
        if to > from {
            total += (to - from).num_milliseconds();
        }
        cursor = Some(cursor.map_or(to, |c| c.max(to)));
    }
    total
}

fn selected_summary(turns: &[Rc<Laid>], range: Range) -> String {
    let mut total = Busy::default();
    for turn in turns {
        let busy = busy_of(turn.work.iter().filter_map(|&(work, start, end)| {
            let (start, end) = clipped(start, end, Some(range));
            (end > start).then_some((work, start, end))
        }));
        total.all += busy.all;
        for (sum, ms) in total.by.iter_mut().zip(busy.by) {
            *sum += ms;
        }
    }
    let mut parts = vec![format!("Slice busy {}", theme::duration(total.all))];
    for work in Work::ALL {
        if total.by[work as usize] > 0 {
            parts.push(format!(
                "{} {}",
                work.label(),
                theme::duration(total.by[work as usize])
            ));
        }
    }
    parts.join(" · ")
}

/// The line above the chart: busy time by kind, and the tokens.
fn summary(t: &Transcript, turns: &[Rc<Laid>]) -> String {
    let mut b = Busy::default();
    for laid in turns {
        b.all += laid.busy.all;
        for (sum, ms) in b.by.iter_mut().zip(laid.busy.by) {
            *sum += ms;
        }
    }
    let mut parts = vec![format!("Busy {}", theme::duration(b.all))];
    for work in Work::ALL {
        let ms = b.by[work as usize];
        if ms > 0 {
            parts.push(format!("{} {}", work.label(), theme::duration(ms)));
        }
    }
    let usage = t.state.usage;
    if usage.total() > 0 {
        let cached = if usage.cached_input_tokens > 0 && usage.input_tokens > 0 {
            format!(
                ", {}% of input cached",
                usage.cached_input_tokens * 100 / usage.input_tokens
            )
        } else {
            String::new()
        };
        parts.push(format!("{} tokens{cached}", theme::tokens(usage.total())));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Event;

    fn transcript(name: &str) -> Transcript {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let events: Vec<Event> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        Transcript::from_events(&events)
    }

    fn now() -> Time {
        chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").unwrap()
    }

    fn row(chart: &Chart, row: usize) -> Vec<(Kind, &str)> {
        chart.rows[row]
            .iter()
            .map(|&i| (chart.spans[i].kind, &*chart.spans[i].label))
            .collect()
    }

    fn file_calls(t: &mut Transcript, cwd: &str) {
        t.state.session.cwd = cwd.to_string();
        for entry in &mut t.entries {
            if let Entry::Turn(turn) = entry {
                for item in &mut turn.items {
                    if let Item::Tool(tool) = item
                        && tool.child.is_none()
                    {
                        tool.call.name = "read_file".to_string();
                        tool.call.arguments =
                            serde_json::json!({"path": format!("{cwd}/src/file.rs")});
                    }
                }
            }
        }
    }

    fn files(frame: &Frame) -> usize {
        usize::from(frame.label == "./src/file.rs")
            + frame.children.iter().map(files).sum::<usize>()
    }

    #[test]
    fn codemode_tools_are_descendants_and_not_double_counted() {
        let t = transcript("timeline-study");
        let model = build(&t, &Children::new(), now());
        let parent = model
            .chart
            .spans
            .iter()
            .find(|s| s.label.starts_with("codemode "))
            .unwrap();
        let nested = model
            .chart
            .spans
            .iter()
            .find(|s| s.label.starts_with("read_file ./src/timeline.rs"))
            .unwrap();
        assert!(
            nested.row > parent.row,
            "nested calls belong below their program"
        );
        assert_eq!(
            model.graph.ms, 77_000,
            "inclusive program time must not be counted again as sibling work"
        );
    }

    #[test]
    fn file_labels_and_hover_use_the_owning_transcript_workspace() {
        let mut parent = transcript("timed");
        let mut child = transcript("timed-child");
        file_calls(&mut parent, "/workspace/parent");
        file_calls(&mut child, "/workspace/child");
        let call = parent
            .turns()
            .next()
            .unwrap()
            .items
            .iter()
            .position(|item| matches!(item, Item::Tool(tool) if tool.child.is_some()))
            .unwrap();
        let children = Children::from([((0, call), &child)]);
        let model = build(&parent, &children, now());
        for within in [None, Some((0, call))] {
            let span = model
                .chart
                .spans
                .iter()
                .find(|span| {
                    matches!(span.detail, Detail::Tool { within: owner, .. } if owner == within)
                        && span.label.starts_with("read_file ")
                })
                .unwrap();
            assert_eq!(&*span.label, "read_file ./src/file.rs");
            let detail = span.detail(&parent, &children);
            assert!(detail.contains("./src/file.rs"), "{detail}");
            assert!(!detail.contains("/workspace/"), "{detail}");
        }
        assert!(files(&model.graph) >= 2);
    }

    #[test]
    fn a_workspace_change_invalidates_finished_labels() {
        let mut t = transcript("timed-child");
        file_calls(&mut t, "/workspace/child");
        let children = Children::new();
        let mut memo = Memo::default();
        let model = build_with(&t, &children, now(), &mut memo, false);
        memo.recycle(Rc::new(model));
        t.state.session.cwd = "/workspace".to_string();
        assert_eq!(
            build_with(&t, &children, now(), &mut memo, false),
            build_with(&t, &children, now(), &mut Memo::default(), false)
        );
    }

    #[test]
    fn the_chart_covers_the_whole_session_and_folds_idle_time() {
        let t = transcript("idle");
        let model = build(&t, &Children::new(), now());
        let chart = &model.chart;
        assert_eq!(
            row(chart, 0),
            [(Kind::Turn, "first"), (Kind::Turn, "second")]
        );
        assert_eq!(chart.breaks.len(), 1);
        assert_eq!(chart.breaks[0].label, "6m");
        // 32s and 8s of turns; the 6m between them takes 6% of that.
        let busy = 40_000.;
        assert!((chart.length - busy * 1.06).abs() < 1., "{}", chart.length);
        let second = &chart.spans[chart.rows[0][1]];
        assert!((second.start - 32_000. - busy * 0.06).abs() < 1.);
        let steps: Vec<_> = row(chart, 1).into_iter().map(|(k, _)| k).collect();
        assert_eq!(
            steps,
            [
                Kind::Model,
                Kind::Approval,
                Kind::Tool,
                Kind::Model,
                Kind::Model,
                Kind::Tool,
                Kind::Model
            ]
        );
        let tool = chart.spans.iter().find(|s| s.kind == Kind::Tool).unwrap();
        assert_eq!(&*tool.label, "shell make test");
        assert_eq!(tool.target, Some((0, 1)));
        let detail = tool.detail(&t, &Children::new());
        assert!(detail.contains("exit 0"), "{detail}");
    }

    #[test]
    fn short_gaps_stay_to_scale() {
        assert_eq!(idle(6 * 60_000), "6m");
        assert_eq!(idle(130 * 60_000), "2h 10m");
        let t = transcript("subagent");
        let chart = build(&t, &Children::new(), now()).chart;
        assert_eq!(chart.breaks, []);
    }

    #[test]
    fn subagent_calls_open_into_their_child() {
        let parent = transcript("timed");
        let child = transcript("timed-child");
        let call = parent
            .turns()
            .next()
            .unwrap()
            .items
            .iter()
            .position(|i| matches!(i, Item::Tool(t) if t.child.is_some()))
            .unwrap();
        let children = Children::from([((0, call), &child)]);
        let chart = build(&parent, &children, now()).chart;
        assert!(
            chart.rows.len() >= 4,
            "turn, steps, child turn, child steps, measured phases"
        );
        assert_eq!(
            row(&chart, 2)
                .into_iter()
                .filter(|(kind, _)| *kind == Kind::Turn)
                .collect::<Vec<_>>(),
            [(
                Kind::Turn,
                "On this machine, run wc -l /etc/hosts and report the line count."
            )]
        );
        let kinds: Vec<_> = row(&chart, 3).into_iter().map(|(k, _)| k).collect();
        assert_eq!(kinds, [Kind::Model, Kind::Tool, Kind::Model]);
        let subagent = chart
            .spans
            .iter()
            .find(|s| s.kind == Kind::Subagent)
            .unwrap();
        for &i in &chart.rows[2] {
            let s = &chart.spans[i];
            if s.kind != Kind::Turn {
                continue;
            }
            assert!(s.start >= subagent.start && s.end <= subagent.end + 1.);
            assert!(
                s.target.is_none(),
                "a child's steps are not in this transcript"
            );
        }
        let model = &chart.spans[chart.rows[1][0]];
        let detail = model.detail(&parent, &children);
        assert!(detail.contains("first output 3.0s"), "{detail}");
        let tool = chart.rows[3]
            .iter()
            .map(|&i| &chart.spans[i])
            .find(|s| s.kind == Kind::Tool)
            .unwrap();
        let detail = tool.detail(&parent, &children);
        assert!(
            detail.starts_with("shell · "),
            "a child's call reads from the child: {detail}"
        );
    }

    #[test]
    fn the_graph_adds_time_up_by_what_ran() {
        let parent = transcript("timed");
        let child = transcript("timed-child");
        let turn = parent.turns().next().unwrap();
        let call = turn
            .items
            .iter()
            .position(|i| matches!(i, Item::Tool(t) if t.child.is_some()))
            .unwrap();
        let model_ms: i64 = turn
            .steps(now())
            .iter()
            .filter(|s| s.kind == StepKind::Model)
            .map(Step::ms)
            .sum();
        let children = Children::from([((0, call), &child)]);
        let model = build(&parent, &children, now());
        let graph = &model.graph;
        let turn = &graph.children[0];
        assert_eq!(graph.ms, turn.ms);
        let groups: Vec<_> = turn
            .children
            .iter()
            .map(|f| (f.label.as_str(), f.ms))
            .collect();
        assert_eq!(groups[0], (parent.turn_model(0).unwrap(), model_ms));
        let subagent = turn
            .children
            .iter()
            .find(|f| f.label == "subagent")
            .unwrap();
        assert_eq!(subagent.ms, 4231);
        let task = &subagent.children[0];
        let inner: Vec<_> = task.children.iter().map(|f| f.label.as_str()).collect();
        assert!(
            inner.contains(&child.turn_model(0).unwrap())
                && inner.contains(&"command")
                && inner.contains(&"self / waiting"),
            "the child's work and uncovered parent time: {inner:?}"
        );
        let command = turn.children.iter().find(|f| f.label == "command").unwrap();
        assert_eq!(command.children.len(), 3);
        assert_eq!(
            command.ms,
            command.children.iter().map(|f| f.ms).sum::<i64>()
        );
        assert!(model.summary.starts_with("Busy "), "{}", model.summary);
        assert!(
            model.summary.contains("subagents 4.2s"),
            "{}",
            model.summary
        );
        assert!(
            model.summary.contains("6.1k tokens, 38% of input cached"),
            "{}",
            model.summary
        );
    }

    #[test]
    fn overlapping_calls_stack_in_rows() {
        let mut chart = Chart::default();
        let mut frontier = Vec::new();
        let at = |s: i64| now() + chrono::Duration::seconds(s);
        let node = |from, to, children| Node {
            id: Identity {
                process: None,
                marker: None,
                owner: None,
                item: None,
                start: 0,
                kind: Kind::Subagent,
            },
            start: at(from),
            end: at(to),
            kind: Kind::Subagent,
            label: "".into(),
            detail: Detail::Text("".into()),
            target: None,
            call: None,
            children,
        };
        let axis = Axis::new([(ms(at(0)), ms(at(10)))]);
        let leaf = node(1, 2, vec![]);
        place(
            &mut chart,
            &mut frontier,
            &axis,
            &node(0, 10, vec![leaf.clone()]),
            0,
            true,
        );
        place(
            &mut chart,
            &mut frontier,
            &axis,
            &node(0, 10, vec![leaf]),
            0,
            true,
        );
        let rows: Vec<_> = chart.spans.iter().map(|s| s.row).collect();
        assert_eq!(
            rows,
            [0, 1, 2, 3],
            "the second call goes below the first's child"
        );
    }

    /// Builds out of time leave turns out until a later build lays them
    /// out, and then match a full build.
    #[test]
    fn builds_out_of_time_catch_up() {
        let t = transcript("multiturn");
        let none = Children::new();
        let full = build_with(&t, &none, now(), &mut Memo::default(), false);
        let mut memo = Memo::default();
        let mut builds = 0;
        let model = loop {
            builds += 1;
            let budget = Some(std::time::Duration::ZERO);
            let model = build_within(&t, &none, now(), &mut memo, false, budget);
            if model.pending == 0 {
                break model;
            }
            assert!(model.chart.spans.len() < full.chart.spans.len());
            memo.recycle(Rc::new(model));
        };
        assert!(builds > 1, "a zero budget lays out one turn a build");
        assert_eq!(model, full);
    }

    /// A memo must build what a fresh build does, after every event of a
    /// session, and again once the view follows a child under a turn that
    /// already ended.
    #[test]
    fn a_memo_builds_what_a_fresh_build_does() {
        for name in ["timed", "multiturn", "subagent", "approval", "plan", "edge"] {
            let path = format!(
                "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
                env!("CARGO_MANIFEST_DIR")
            );
            let events: Vec<Event> = std::fs::read_to_string(path)
                .unwrap()
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let (mut t, mut memo) = (Transcript::default(), Memo::default());
            for e in &events {
                t.push(e);
                let none = Children::new();
                for graph in [false, true] {
                    let model = build_with(&t, &none, now(), &mut memo, graph);
                    assert_eq!(
                        model,
                        build_with(&t, &none, now(), &mut Memo::default(), graph),
                        "{name} after event {}",
                        e.seq
                    );
                    if !graph {
                        memo.recycle(Rc::new(model));
                    }
                }
            }
        }

        let parent = transcript("timed");
        let child = transcript("timed-child");
        let mut items = parent.turns().next().unwrap().items.iter();
        let call = items
            .position(|i| matches!(i, Item::Tool(t) if t.child.is_some()))
            .unwrap();
        let mut memo = Memo::default();
        build_with(&parent, &Children::new(), now(), &mut memo, false);
        let children = Children::from([((0, call), &child)]);
        assert_eq!(
            build_with(&parent, &children, now(), &mut memo, false),
            build_with(&parent, &children, now(), &mut Memo::default(), false)
        );
    }
    #[test]
    fn detail_toggle_reuses_laid_but_not_geometry_or_accounting() {
        let parent = transcript("timed");
        let child = transcript("timed-child");
        let call = parent
            .turns()
            .next()
            .unwrap()
            .items
            .iter()
            .position(|i| matches!(i, Item::Tool(t) if t.child.is_some()))
            .unwrap();
        let children = Children::from([((0, call), &child)]);
        let mut memo = Memo::default();
        let expanded =
            build_presentation(&parent, &children, now(), &mut memo, true, None, None, true);
        let laid = memo.turns[&0].1.clone();
        memo.recycle(Rc::new(expanded.clone()));
        let collapsed = build_presentation(
            &parent,
            &children,
            now(),
            &mut memo,
            true,
            None,
            None,
            false,
        );
        assert!(Rc::ptr_eq(&laid, &memo.turns[&0].1));
        assert_eq!(expanded.graph, collapsed.graph);
        assert_eq!(expanded.summary, collapsed.summary);
        assert_eq!(expanded.chart.axis, collapsed.chart.axis);
        assert!(collapsed.chart.rows.len() < expanded.chart.rows.len());
        assert!(
            !collapsed
                .chart
                .spans
                .iter()
                .any(|s| s.kind == Kind::Turn && s.id.owner.is_some())
        );
        assert!(
            collapsed
                .chart
                .spans
                .iter()
                .any(|s| s.kind == Kind::Subagent)
        );
        memo.recycle(Rc::new(collapsed));
        let again =
            build_presentation(&parent, &children, now(), &mut memo, true, None, None, true);
        assert_eq!(expanded, again);
    }
}

#[cfg(all(test, feature = "perf"))]
mod workload_perf {
    use super::*;
    use crate::bench::{Timer, headless};
    use std::hint::black_box;

    #[test]
    #[ignore = "manual headless performance comparison"]
    fn bench_workload_flame() {
        let now: Time = "2026-01-02T03:00:00Z".parse().unwrap();
        for count in [8, 300, 3000] {
            for style in ["ordered", "reversed", "overlap"] {
                let spans: Vec<_> = (0..count)
                    .map(|i| {
                        let slot = match style {
                            "reversed" => count - i,
                            "overlap" => i % 10,
                            _ => i,
                        };
                        let start = now
                            + chrono::Duration::milliseconds(i64::try_from(slot).unwrap() * 100);
                        (
                            Work::Tools,
                            start,
                            start + chrono::Duration::milliseconds(150),
                        )
                    })
                    .collect();
                headless::measure(&format!("viewer.flame_busy.{count}.{style}"), count, || {
                    let timer = Timer::start();
                    black_box(busy_of(black_box(&spans).iter().copied()));
                    (timer.stop(), 1)
                });
            }
        }
    }
}
