//! Where a session's time went, as spans to draw: a flame chart laid out
//! in time, turn over step over the steps of subagents, and a flame graph
//! that adds the same time up by what ran. Building them does no drawing,
//! so it is tested here and cached by the view.

use std::collections::HashMap;

use ev_protocol::{
    Entry, Item, ModelCall, StepKind, Time, ToolCallItem, Transcript, Turn, TurnStep as Step,
};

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
}

/// The children of subagent calls the view follows, by entry and item.
pub type Children<'a> = HashMap<(usize, usize), &'a Transcript>;

/// A span of the flame chart. Times are on the chart's axis, in
/// milliseconds where turns run and less where the session was idle.
#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    pub row: usize,
    pub start: f64,
    pub end: f64,
    pub kind: Kind,
    pub label: String,
    /// What the line under the chart says while the pointer is over it.
    pub detail: String,
    /// The call in this session's transcript that it stands for.
    pub target: Option<(usize, usize)>,
    pub call: Option<ModelCall>,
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
}

/// A frame of the flame graph: the time of everything under it.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub label: String,
    pub kind: Kind,
    pub ms: i64,
    /// Ordered by time, longest first.
    pub children: Vec<Frame>,
}

/// Everything the panel draws, built once per change of the transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub chart: Chart,
    pub graph: Frame,
    pub summary: String,
}

pub fn build(t: &Transcript, children: &Children, now: Time) -> Model {
    let turns = turn_nodes(t, Some(children), now);
    let axis = Axis::new(&turns);
    let mut chart = Chart {
        length: axis.length,
        breaks: axis.breaks(),
        ..Chart::default()
    };
    let mut frontier = Vec::new();
    for node in &turns {
        place(&mut chart, &mut frontier, &axis, node, 0);
    }
    Model {
        chart,
        graph: graph(t, children, now),
        summary: summary(t, now),
    }
}

/// A span in real time, before it is placed.
#[derive(Debug, Clone)]
struct Node {
    start: Time,
    end: Time,
    kind: Kind,
    label: String,
    detail: String,
    target: Option<(usize, usize)>,
    call: Option<ModelCall>,
    children: Vec<Node>,
}

/// The turns of `t` with their steps. `children`, given for the top
/// session only, holds the child sessions of its subagent calls.
fn turn_nodes(t: &Transcript, children: Option<&Children>, now: Time) -> Vec<Node> {
    let mut nodes = Vec::new();
    let mut number = 0;
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        number += 1;
        let steps = turn
            .steps(now)
            .iter()
            .map(|step| step_node(turn, entry, step, children, now))
            .collect();
        let end = turn.end_time(now);
        let prompt = prompt(turn);
        let status = turn
            .end
            .as_ref()
            .map_or("running", |(_, end)| end.status.as_str());
        let tokens = turn
            .end
            .as_ref()
            .map(|(_, end)| format!(" · {} tokens", theme::tokens(end.usage.total())))
            .unwrap_or_default();
        nodes.push(Node {
            start: turn.start,
            end,
            kind: Kind::Turn,
            detail: format!(
                "Turn {number} · {} · {status}{tokens} · {prompt}",
                theme::duration((end - turn.start).num_milliseconds())
            ),
            label: prompt,
            target: None,
            call: None,
            children: steps,
        });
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
    children: Option<&Children>,
    now: Time,
) -> Node {
    let ms = step.ms();
    let mut node = Node {
        start: step.start,
        end: step.end,
        kind: Kind::Model,
        label: String::new(),
        detail: String::new(),
        target: None,
        call: step.call,
        children: Vec::new(),
    };
    match step.kind {
        StepKind::Model => {
            node.label = "model".into();
            node.detail = model_detail("model", ms, step.call.as_ref());
        }
        StepKind::Compact => {
            node.kind = Kind::Compact;
            node.label = "compaction".into();
            node.detail = compact_detail(turn, step, ms);
        }
        StepKind::Approval => {
            node.kind = Kind::Approval;
            node.label = "approval".into();
            node.detail = approval_detail(turn, step, ms);
        }
        StepKind::Queued | StepKind::Tool => {
            let Some(tool) = tool_at(turn, step.item) else {
                return node;
            };
            let target = step.item.map(|item| (entry, item));
            node.target = children.and(target);
            node.label = format!("{} {}", tool.call.name, tools::hint(&tool.call));
            if step.kind == StepKind::Queued {
                node.kind = Kind::Queued;
                node.detail = format!(
                    "queued · {} · {} behind the calls before it",
                    node.label,
                    theme::duration(ms)
                );
                return node;
            }
            node.kind = if tool.child.is_some() {
                Kind::Subagent
            } else {
                Kind::Tool
            };
            node.detail = tool_detail(tool, ms);
            if let (Some(children), Some(target)) = (children, target)
                && let Some(child) = children.get(&target)
            {
                node.children = turn_nodes(child, None, now);
            }
        }
    }
    node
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
        approval.tool,
        approval.effect,
        theme::duration(ms)
    )
}

fn tool_detail(tool: &ToolCallItem, ms: i64) -> String {
    let result = tool.result.as_ref();
    let mut parts = vec![
        tool.call.name.clone(),
        tools::hint(&tool.call),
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
    parts.retain(|p| !p.is_empty());
    parts.dedup();
    parts.join(" · ")
}

/// Maps real time onto the chart: turns run at one millisecond per
/// millisecond, and long gaps between them fold into short breaks.
struct Axis {
    /// Real start and end in milliseconds, axis start, and scale.
    pieces: Vec<(i64, i64, f64, f64)>,
    idle: Vec<(f64, f64, i64)>,
    length: f64,
}

impl Axis {
    fn new(turns: &[Node]) -> Self {
        let mut busy: Vec<(i64, i64)> = Vec::new();
        for node in turns {
            let (from, to) = (ms(node.start), ms(node.end).max(ms(node.start) + 1));
            match busy.last_mut() {
                Some(last) if from <= last.1 + IDLE_MS => last.1 = last.1.max(to),
                _ => busy.push((from, to)),
            }
        }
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

    fn at(&self, time: Time) -> f64 {
        let t = ms(time);
        let Some(first) = self.pieces.first() else {
            return 0.;
        };
        if t <= first.0 {
            return 0.;
        }
        for &(from, to, start, scale) in &self.pieces {
            if t <= to {
                #[allow(clippy::cast_precision_loss)]
                let into = (t - from) as f64;
                return start + into * scale;
            }
        }
        self.length
    }

    fn breaks(&self) -> Vec<Break> {
        self.idle
            .iter()
            .map(|&(start, end, real)| Break {
                start,
                end,
                label: format!("{} idle", idle(real)),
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
fn place(chart: &mut Chart, frontier: &mut Vec<f64>, axis: &Axis, node: &Node, row: usize) {
    let (start, end) = (axis.at(node.start), axis.at(node.end));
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
        place(chart, frontier, axis, child, at + 1);
    }
}

/// The flame graph: session, turn, kind of work, then what ran.
fn graph(t: &Transcript, children: &Children, now: Time) -> Frame {
    let mut root = Frame::new("session", Kind::Session);
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        let mut frame = Frame::new(&prompt(turn), Kind::Turn);
        add_steps(&mut frame, turn, entry, Some(children), now);
        root.merge(frame);
    }
    root.settle();
    root
}

/// Adds the steps of a turn under `frame`, by kind and then by what ran.
fn add_steps(frame: &mut Frame, turn: &Turn, entry: usize, children: Option<&Children>, now: Time) {
    for step in turn.steps(now) {
        let tool = tool_at(turn, step.item);
        let (kind, group, name) = classify(&step, tool);
        let mut leaf = Frame::new(&name, kind);
        leaf.ms = step.ms();
        if let (Some(children), Some(item)) = (children, step.item)
            && kind == Kind::Subagent
            && step.kind == StepKind::Tool
            && let Some(child) = children.get(&(entry, item))
        {
            for (e, entry) in child.entries.iter().enumerate() {
                if let Entry::Turn(turn) = entry {
                    add_steps(&mut leaf, turn, e, None, now);
                }
            }
        }
        let mut parent = Frame::new(group, kind);
        if name.is_empty() {
            parent.ms = leaf.ms;
            parent.children = leaf.children;
        } else {
            parent.children.push(leaf);
        }
        frame.merge(parent);
    }
}

/// The kind, group, and name of a step in the flame graph.
fn classify(step: &Step, tool: Option<&ToolCallItem>) -> (Kind, &'static str, String) {
    match (step.kind, tool) {
        (StepKind::Model, _) => (Kind::Model, "model", String::new()),
        (StepKind::Compact, _) => (Kind::Compact, "compaction", String::new()),
        (StepKind::Approval, _) => (Kind::Approval, "waiting", String::new()),
        (StepKind::Queued, _) => (Kind::Queued, "queued", String::new()),
        (StepKind::Tool, None) => (Kind::Tool, "tools", String::new()),
        (StepKind::Tool, Some(tool)) => {
            let hint: String = tools::hint(&tool.call).chars().take(LABEL_CHARS).collect();
            match tool.call.name.as_str() {
                "shell" => (Kind::Tool, "command", hint),
                "read_file" | "edit_file" | "write_file" => (Kind::Tool, "files", hint),
                "glob_files" | "grep_files" => (Kind::Tool, "search", hint),
                "subagent" => (Kind::Subagent, "subagent", hint),
                _ => (Kind::Tool, "tools", tool.call.name.clone()),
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
        }
        self.children.sort_by_key(|c| std::cmp::Reverse(c.ms));
    }
}

/// The time of the session's own steps by kind, each counted once where
/// steps overlap.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Busy {
    pub all: i64,
    pub model: i64,
    pub tools: i64,
    pub waiting: i64,
    pub subagents: i64,
}

pub fn busy(t: &Transcript, now: Time) -> Busy {
    let mut by: HashMap<&'static str, Vec<(Time, Time)>> = HashMap::new();
    for turn in t.turns() {
        for step in turn.steps(now) {
            let kind = match step.kind {
                StepKind::Model | StepKind::Compact => "model",
                StepKind::Approval => "waiting",
                StepKind::Queued => continue,
                StepKind::Tool if tool_at(turn, step.item).is_some_and(|t| t.child.is_some()) => {
                    "subagents"
                }
                StepKind::Tool => "tools",
            };
            by.entry(kind).or_default().push((step.start, step.end));
            by.entry("all").or_default().push((step.start, step.end));
        }
    }
    let mut union = |kind| by.get_mut(kind).map_or(0, |spans| union_ms(spans));
    Busy {
        all: union("all"),
        model: union("model"),
        tools: union("tools"),
        waiting: union("waiting"),
        subagents: union("subagents"),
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

/// The line above the chart: busy time by kind, and the tokens.
fn summary(t: &Transcript, now: Time) -> String {
    let b = busy(t, now);
    let mut parts = vec![format!("Busy {}", theme::duration(b.all))];
    for (label, ms) in [
        ("model", b.model),
        ("tools", b.tools),
        ("waiting on approval", b.waiting),
        ("subagents", b.subagents),
    ] {
        if ms > 0 {
            parts.push(format!("{label} {}", theme::duration(ms)));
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
            .map(|&i| (chart.spans[i].kind, chart.spans[i].label.as_str()))
            .collect()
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
        assert_eq!(chart.breaks[0].label, "6m idle");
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
        assert_eq!(tool.label, "shell make test");
        assert_eq!(tool.target, Some((0, 1)));
        assert!(tool.detail.contains("exit 0"), "{}", tool.detail);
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
        assert_eq!(chart.rows.len(), 4, "turn, steps, child turn, child steps");
        assert_eq!(
            row(&chart, 2),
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
            assert!(s.start >= subagent.start && s.end <= subagent.end + 1.);
            assert!(
                s.target.is_none(),
                "a child's steps are not in this transcript"
            );
        }
        let model = &chart.spans[chart.rows[1][0]];
        assert!(
            model.detail.contains("first output 3.0s"),
            "{}",
            model.detail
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
        assert_eq!(groups[0], ("model", model_ms));
        let subagent = turn
            .children
            .iter()
            .find(|f| f.label == "subagent")
            .unwrap();
        assert_eq!(subagent.ms, 4231);
        let task = &subagent.children[0];
        let inner: Vec<_> = task.children.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(inner, ["model", "command"], "the child's time, by kind");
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
            start: at(from),
            end: at(to),
            kind: Kind::Subagent,
            label: String::new(),
            detail: String::new(),
            target: None,
            call: None,
            children,
        };
        let axis = Axis::new(&[node(0, 10, vec![])]);
        let leaf = node(1, 2, vec![]);
        place(
            &mut chart,
            &mut frontier,
            &axis,
            &node(0, 10, vec![leaf.clone()]),
            0,
        );
        place(
            &mut chart,
            &mut frontier,
            &axis,
            &node(0, 10, vec![leaf]),
            0,
        );
        let rows: Vec<_> = chart.spans.iter().map(|s| s.row).collect();
        assert_eq!(
            rows,
            [0, 1, 2, 3],
            "the second call goes below the first's child"
        );
    }
}
