//! The rows of the transcript list: which rows the entries show, given
//! what the reader opened or folded, and the shape of each, which changes
//! when its row needs measuring again.

use std::collections::HashMap;
use std::ops::ControlFlow;

use rustc_hash::{FxHashMap, FxHashSet};

use ev_protocol::{Entry, Item, Streamed, Transcript, Turn};

use super::Key;
use crate::diff;
use crate::markdown::{self, Block, Growing};
use crate::subagent::Child;
use crate::tools;

mod cache;
mod folds;
mod paths;

pub(super) use cache::{ToolCache, ToolView, tool_view_with};
pub(crate) use folds::Folds;

#[cfg(test)]
pub(super) use tests::{rows_with, shape, tool_view};

/// A row inside one turn: an item, a run of calls, or a call inside an
/// open run.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Step {
    Item(usize, usize),
    Activity(usize, usize),
    Run(usize, usize),
    /// An activity item inside an open group or tool run.
    Nested(usize, usize),
    /// The turn's plan, where its first plan call is.
    Plan(usize, usize),
    /// What a child does while it has no steps to show.
    Empty,
}

/// One row of the transcript list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Row {
    Setup(usize),
    SetupDetails(usize),
    Turn(usize),
    Item(usize, usize),
    /// An outer thinking/tool section keyed by its first source item.
    Activity(usize, usize),
    /// A run of tool calls that starts at an item, shown as one line.
    Run(usize, usize),
    /// An activity item inside an open group or tool run.
    Nested(usize, usize),
    /// The turn's plan, at its first plan call.
    Plan(usize, usize),
    /// How a finished turn went.
    TurnEnd(usize),
    Note(usize),
    /// A step of the child of a subagent call, under that call.
    Child((usize, usize), Step),
    /// A file of the tests a shell call ran, or one of its cases, under
    /// that call.
    Test(TestRow),
    /// A line of the diff of a file change, under its call.
    Diff(DiffRow),
    /// A block of the text the model streams, at the end of the running
    /// turn, until its message replaces it: one row per final block and
    /// one for the blocks that may still change, so that a frame lays out
    /// only the blocks in view.
    Stream(usize, usize),
    /// The live compaction phase, after the running turn's content.
    Compacting(usize),
    /// A line being spoken in the voice, by its place in the lines, after
    /// every entry, until its final words land in the log.
    Voice(usize, usize),
}

/// A file of a test run, or a case of it when `case` is set.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct TestRow {
    pub(super) entry: usize,
    pub(super) item: usize,
    pub(super) file: usize,
    pub(super) case: Option<usize>,
    /// The call shows inside an open run.
    pub(super) nested: bool,
}

impl TestRow {
    pub(super) fn key(self) -> Key {
        Key::top(self.entry, self.item)
    }
}

/// A line of the diff a call shows, or the row that shows the lines a
/// long diff hides; `edge` says where it sits in the diff's box.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct DiffRow {
    pub(super) entry: usize,
    pub(super) item: usize,
    pub(super) line: DiffLine,
    pub(super) edge: diff::Edge,
    /// The call shows inside an open run.
    pub(super) nested: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum DiffLine {
    Line(usize),
    /// "Show all", and how many lines it shows.
    ShowAll(usize),
}

/// The tool that asks the reader questions.
const ASK: &str = "ask";

/// The most children the open timeline follows beyond those shown in
/// place, so a session with many subagents stays cheap.
const TIMELINE_CHILDREN: usize = 32;

/// Whether an item joins runs: a subagent call with a child stands on
/// its own line, so that it can open in place, an ask call shows as its
/// questions, and a test run that failed shows its failures.
fn joins_runs(item: &Item, shell_safe: bool) -> bool {
    matches!(item, Item::Tool(tool) if tool.child.is_none() && tool.call.name != ASK
        && tool.call.name != "codemode"
        && !tools::is_mcp(&tool.call)
        && (!matches!(tool.call.name.as_str(), "shell" | "experiment") || shell_safe)
        && tool.result.as_ref().is_none_or(|r| r.attachments.is_none()
            && !r.interrupted && (!r.failed || r.skipped)))
        && test_facts(Some(item)).is_none_or(|t| t.totals.failed == 0)
}

/// only completed foreground origins with structured success may disappear in a run.
fn foreground_shell(t: &Transcript, entry: usize, index: usize, item: &Item) -> bool {
    let Item::Tool(tool) = item else { return false };
    let action = tool.call.arguments.get("action");
    if !matches!(tool.call.name.as_str(), "shell" | "experiment")
        || action.is_some_and(|action| action.as_str() != Some("run"))
    {
        return false;
    }
    let Some(result) = &tool.result else {
        return false;
    };
    if result.failed
        || result.interrupted
        || result.skipped
        || result.attachments.is_some()
        || result
            .facts
            .as_ref()
            .and_then(|f| f.tests.as_ref())
            .is_some_and(|tests| tests.totals.failed > 0)
        || !result
            .facts
            .as_ref()
            .and_then(|f| f.shell.as_ref())
            .is_some_and(|shell| !shell.background && shell.exit_code == Some(0))
    {
        return false;
    }
    let at = (entry, index);
    t.shells.process(at).is_some_and(|process| {
        process.origin == at
            && !process
                .observations
                .iter()
                .any(|observation| observation.running == Some(true))
    })
}

/// Whether an item is an ask call whose questions the turn shows.
fn shown_as_question(turn: &Turn, item: &Item) -> bool {
    let Item::Tool(tool) = item else { return false };
    tool.call.name == ASK
        && turn.items.iter().any(
            |i| matches!(i, Item::Question { question, .. } if question.call_id == tool.call.id),
        )
}

fn is_plan(item: &Item) -> bool {
    matches!(item, Item::Tool(tool) if tool.is_plan())
}

/// The turn's first plan call, where its plan shows; later plan calls
/// update that plan in place.
fn first_plan(turn: &Turn) -> Option<usize> {
    turn.items.iter().position(is_plan)
}

/// all consumers use the same visible item sequence, including child turns.
#[derive(Clone, Copy)]
pub(super) struct RunContext<'a> {
    pub(super) transcript: &'a Transcript,
    pub(super) folds: &'a Folds,
    pub(super) key: Key,
    pub(super) originals: bool,
}

impl RunContext<'_> {
    pub(super) fn hidden(self, item: usize) -> bool {
        super::terminal::consumed(
            self.transcript,
            self.folds,
            Key { item, ..self.key },
            self.originals,
        )
    }

    fn command(self, item: usize, value: &Item) -> bool {
        foreground_shell(self.transcript, self.key.entry, item, value)
    }
}

/// Calls `f` with each run of four or more tool calls in a row, as an
/// item range, in order, until it breaks. The first plan call stands
/// apart, and later ones neither join nor end a run.
fn each_run_with(
    turn: &Turn,
    source: Option<RunContext<'_>>,
    mut f: impl FnMut((usize, usize)) -> ControlFlow<()>,
) {
    let plan = first_plan(turn);
    let hidden = |index| source.is_some_and(|source| source.hidden(index));
    let command = |index, item: &Item| source.is_some_and(|source| source.command(index, item));
    // preserve mixed runs of four; shorter segments may contain command pairs.
    let mut emit = |first, end, calls| {
        if calls >= 4 {
            return f((first, end));
        }
        let mut commands = None;
        for index in first..=end {
            if index < end
                && (hidden(index) || (is_plan(&turn.items[index]) && Some(index) != plan))
            {
                continue;
            }
            if index < end && command(index, &turn.items[index]) {
                let (start, count) = commands.unwrap_or((index, 0));
                commands = Some((start, count + 1));
            } else if let Some((start, count)) = commands.take()
                && count >= 2
                && f((start, index)).is_break()
            {
                return ControlFlow::Break(());
            }
        }
        ControlFlow::Continue(())
    };
    let mut open = None;
    for (index, item) in turn.items.iter().enumerate() {
        if hidden(index) || (is_plan(item) && Some(index) != plan) {
            continue;
        }
        if joins_runs(item, command(index, item)) && !is_plan(item) {
            let (first, calls) = open.unwrap_or((index, 0));
            open = Some((first, calls + 1));
        } else if let Some((first, calls)) = open.take()
            && emit(first, index, calls).is_break()
        {
            return;
        }
    }
    if let Some((first, calls)) = open {
        let _ = emit(first, turn.items.len(), calls);
    }
}

/// The lookup for rendering and reveal paths; `key` scopes the turn.
pub(super) fn find_run_with(
    context: RunContext<'_>,
    turn: &Turn,
    pick: impl Fn((usize, usize)) -> bool,
) -> Option<(usize, usize)> {
    let mut found = None;
    each_run_with(turn, Some(context), |run| {
        if pick(run) {
            found = Some(run);
            ControlFlow::Break(())
        } else {
            ControlFlow::Continue(())
        }
    });
    found
}

pub(super) fn run_end_with(context: RunContext<'_>, turn: &Turn) -> usize {
    find_run_with(context, turn, |r| r.0 == context.key.item).map_or(context.key.item, |r| r.1)
}

/// Buffers that the steps of one turn after another reuse.
#[derive(Default)]
struct Scratch {
    steps: Vec<Step>,
    runs: Vec<(usize, usize)>,
}

/// The steps of one turn into `scratch.steps`: its items, with runs of
/// calls as one step and, when `open` says a run is open, its calls
/// under it.
fn steps_with(
    turn: &Turn,
    entry: usize,
    open: impl Fn(usize) -> bool,
    scratch: &mut Scratch,
    source: Option<RunContext<'_>>,
    unified: bool,
) {
    let Scratch { steps, runs } = scratch;
    runs.clear();
    if !unified {
        each_run_with(turn, source, |run| {
            runs.push(run);
            ControlFlow::Continue(())
        });
    }
    steps.clear();
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    let mut item = 0;
    let mut run = 0;
    while item < turn.items.len() {
        if let Some(&(start, end)) = runs.get(run).filter(|r| r.0 == item) {
            run += 1;
            steps.push(Step::Run(entry, start));
            if open(start) {
                let calls = (start..end)
                    .filter(|i| !is_plan(&turn.items[*i]) && !source.is_some_and(|s| s.hidden(*i)));
                steps.extend(calls.map(|i| Step::Nested(entry, i)));
            }
            item = end;
            continue;
        }
        if Some(item) == plan {
            steps.push(Step::Plan(entry, item));
        } else if !is_plan(&turn.items[item])
            && !matches!(
                &turn.items[item],
                Item::Note(ev_protocol::Note::ForkCreated {
                    anchor: Some(_),
                    ..
                })
            )
            && !shown_as_question(turn, &turn.items[item])
            && !matches!(&turn.items[item], Item::Thinking { text, .. } if text.trim().is_empty())
        {
            steps.push(Step::Item(entry, item));
        }
        item += 1;
    }
    // receipts keep their append-only item keys, but follow the message they name.
    for (item, value) in turn.items.iter().enumerate().rev() {
        let Item::Note(ev_protocol::Note::ForkCreated {
            anchor: Some(anchor),
            ..
        }) = value
        else {
            continue;
        };
        let containing_run = runs
            .iter()
            .find(|(start, end)| start <= anchor && anchor < end);
        let position = steps.iter().rposition(|step| match step {
            Step::Item(_, i) | Step::Nested(_, i) | Step::Plan(_, i) => i == anchor,
            Step::Run(_, i) => containing_run.is_some_and(|(start, _)| start == i),
            _ => false,
        });
        if let Some(position) = position {
            steps.insert(position + 1, Step::Item(entry, item));
        } else {
            steps.push(Step::Item(entry, item));
        }
    }
}

/// The steps a child shows under its call: what it did and said, without
/// the task it was given, which the call already shows.
fn child_steps_with_ranges(
    t: &Transcript,
    folds: &Folds,
    call: (usize, usize),
    originals: bool,
    unified: bool,
) -> Vec<Step> {
    let mut all = Vec::new();
    let mut scratch = Scratch::default();
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        let open = |start| folds.runs.contains(&Key::child(call, entry, start));
        steps_with(
            turn,
            entry,
            open,
            &mut scratch,
            Some(RunContext {
                transcript: t,
                folds,
                key: Key::child(call, entry, 0),
                originals,
            }),
            unified,
        );
        for &step in &scratch.steps {
            if matches!(step, Step::Item(_, i) if matches!(turn.items[i], Item::User { .. })
                || super::terminal::consumed(t, folds, Key::child(call, entry, i), originals))
            {
                continue;
            }
            all.push(step);
        }
    }
    if all.is_empty() {
        all.push(Step::Empty);
    }
    all
}

/// The rows of the entries from `from` on, with the diffs of `views`.
fn rows_with_ranges(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
    unified: bool,
) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut scratch = Scratch::default();
    let cwd = &t.state.session.cwd;
    for (entry, e) in t.entries.iter().enumerate().skip(from) {
        let turn = match e {
            Entry::Turn(turn) => turn,
            Entry::Setup(_) => {
                rows.push(Row::Setup(entry));
                if folds.setup.contains(&entry) {
                    rows.push(Row::SetupDetails(entry));
                }
                continue;
            }
            Entry::Note(_) => {
                rows.push(Row::Note(entry));
                continue;
            }
        };
        rows.push(Row::Turn(entry));
        if !folds.open.contains(&entry) {
            if turn
                .end
                .as_ref()
                .is_some_and(|(_, end)| end.reason == ev_protocol::EndReason::Compaction)
            {
                rows.push(Row::TurnEnd(entry));
            }
            continue;
        }
        let open = |start| folds.runs.contains(&Key::top(entry, start));
        steps_with(
            turn,
            entry,
            open,
            &mut scratch,
            Some(RunContext {
                transcript: t,
                folds,
                key: Key::top(entry, 0),
                originals,
            }),
            unified,
        );
        for &step in &scratch.steps {
            match step {
                Step::Activity(e, i) => rows.push(Row::Activity(e, i)),
                Step::Run(e, i) => rows.push(Row::Run(e, i)),
                Step::Nested(e, i) => {
                    rows.push(Row::Nested(e, i));
                    tool_detail_rows(turn, folds, views, (e, i), cwd, true, &mut rows);
                }
                Step::Plan(e, i) => rows.push(Row::Plan(e, i)),
                Step::Item(e, i) => {
                    if super::terminal::consumed(t, folds, Key::top(e, i), originals) {
                        continue;
                    }
                    rows.push(Row::Item(e, i));
                    tool_detail_rows(turn, folds, views, (e, i), cwd, false, &mut rows);
                    let child = children.get(&(e, i));
                    if let Some(child) = child.filter(|_| folds.calls.contains(&Key::top(e, i))) {
                        let steps = child_steps_with_ranges(
                            &child.transcript,
                            folds,
                            (e, i),
                            originals,
                            unified,
                        );
                        rows.extend(steps.into_iter().map(|s| Row::Child((e, i), s)));
                    }
                }
                Step::Empty => {}
            }
        }
        if turn.end.is_some() {
            rows.push(Row::TurnEnd(entry));
        }
    }
    rows
}

/// The tests a finished shell call reported, when the call has them.
fn test_facts(item: Option<&Item>) -> Option<&ev_protocol::TestFacts> {
    let Some(Item::Tool(tool)) = item else {
        return None;
    };
    let result = tool
        .result
        .as_ref()
        .filter(|r| !r.failed && !r.interrupted)?;
    let tests = result.facts.as_ref()?.tests.as_ref()?;
    (tool.call.name == "shell" && tests.totals.tests > 0).then_some(tests)
}

/// The files of the tests a call ran, while they show, and the cases of
/// the files that are open.
fn test_rows(
    turn: &Turn,
    folds: &Folds,
    (entry, item): (usize, usize),
    nested: bool,
    rows: &mut Vec<Row>,
) {
    let Some(tests) = test_facts(turn.items.get(item)) else {
        return;
    };
    if !folds.tests_open(Key::top(entry, item), tests.totals.failed > 0) {
        return;
    }
    for (file, f) in tests.files.iter().enumerate() {
        let row = TestRow {
            entry,
            item,
            file,
            case: None,
            nested,
        };
        rows.push(Row::Test(row));
        if folds.test_open(row, f.failed() > 0) {
            rows.extend((0..f.cases.len()).map(|case| {
                Row::Test(TestRow {
                    case: Some(case),
                    ..row
                })
            }));
        }
    }
}

/// a call's test details followed by its visible diff lines.
fn tool_detail_rows(
    turn: &Turn,
    folds: &Folds,
    views: &ToolCache,
    (entry, item): (usize, usize),
    cwd: &str,
    nested: bool,
    rows: &mut Vec<Row>,
) {
    test_rows(turn, folds, (entry, item), nested, rows);
    let Some(Item::Tool(tool)) = turn.items.get(item) else {
        return;
    };
    let key = Key::top(entry, item);
    if !tools::has_diff(&tool.call, tool.result.as_ref()) {
        return;
    }
    let inside = *views
        .diff_inside
        .borrow_mut()
        .entry((key, tool.result.is_some()))
        .or_insert_with(|| Folds::diff_default(cwd, tool));
    if inside == folds.calls.contains(&key) {
        return;
    }
    // a diff is built when its rows draw; counting its lines is cheaper,
    // which matters when a long session opens with its turns open. the
    // count is kept: every layout of open turns needs it again.
    let cached = (key, tool.result.is_some());
    let built = views
        .views
        .borrow()
        .get(&(key, tool.result.is_some(), true))
        .map(|view| match &view.body {
            tools::Body::Diff(diff) => Some(diff.lines.len()),
            _ => None,
        });
    let lines = match built {
        Some(Some(lines)) => lines,
        Some(None) => return,
        None => *views
            .diff_lens
            .borrow_mut()
            .entry(cached)
            .or_insert_with(|| tools::diff_len(&tool.call, tool.result.as_ref())),
    };
    let (count, hidden) = diff::split_shown(lines, folds.full.contains(&key));
    let total = count + usize::from(hidden > 0);
    let lines = (0..count).map(DiffLine::Line);
    let more = (hidden > 0).then_some(DiffLine::ShowAll(hidden));
    rows.extend(lines.chain(more).enumerate().map(|(n, line)| {
        Row::Diff(DiffRow {
            entry,
            item,
            nested,
            line,
            edge: diff::Edge {
                first: n == 0,
                last: n + 1 == total,
            },
        })
    }));
}

/// The subagent calls whose children to follow: those the reader opened
/// and, once the stream is live, those that run.
pub(super) fn wanted_children(
    t: &Transcript,
    folds: &Folds,
    live: bool,
    timeline: bool,
    changes: bool,
) -> Vec<((usize, usize), ev_protocol::Child)> {
    let mut wanted = Vec::new();
    let mut extra = 0;
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        for (item, i) in turn.items.iter().enumerate() {
            let Item::Tool(tool) = i else { continue };
            let Some(child) = &tool.child else { continue };
            let durable = t.state.delegations.iter().find(|d| d.call == tool.call.id);
            if durable.is_none()
                && t.state.delegations.iter().any(|d| {
                    child.session.starts_with(&d.child) || d.child.starts_with(&child.session)
                })
            {
                continue;
            }
            let running = live
                && durable.map_or(turn.end.is_none() && tool.result.is_none(), |d| {
                    !d.terminal()
                });
            // the Changes view shows what every child changed.
            if running || changes || folds.calls.contains(&Key::top(entry, item)) {
                wanted.push(((entry, item), child.clone()));
            } else if timeline && extra < TIMELINE_CHILDREN {
                // the timeline shows what every child did.
                extra += 1;
                wanted.push(((entry, item), child.clone()));
            }
        }
    }
    wanted
}

/// Whether a step of a child sits tight against the step before it.
pub(super) fn step_quiet(t: &Transcript, step: Step) -> bool {
    match step {
        Step::Item(e, i) => matches!(
            t.entries.get(e),
            Some(Entry::Turn(turn)) if matches!(turn.items.get(i), Some(Item::Tool(_) | Item::Approval { .. }))
        ),
        Step::Activity(..) | Step::Run(..) | Step::Nested(..) | Step::Empty => true,
        Step::Plan(..) => false,
    }
}

/// display projection uses a single activity disclosure, independent of raw runs.
pub(super) fn shaped_rows_with_originals(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
) -> Vec<(Row, u64)> {
    let shaped = rows_with_ranges(t, folds, children, views, from, originals, true)
        .into_iter()
        .map(|row| {
            let shape = shape_with_originals(t, folds, children, row, Some(views), originals);
            (row, shape)
        })
        .collect();
    activity_rows(t, folds, children, shaped, originals, from, Some(views))
}

/// source ranges, not rendered rows, define counts and stable first-item keys.
pub(super) fn activity_ranges(turn: &Turn) -> Vec<(usize, usize)> {
    let eligible = |item: &Item| activity_eligible(turn, item);
    let mut ranges = Vec::new();
    let mut start = None;
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    for (i, item) in turn.items.iter().enumerate() {
        // later plan updates have no row and are transparent to inner runs too.
        if is_plan(item) && Some(i) != plan {
            continue;
        }
        if eligible(item) {
            start.get_or_insert(i);
        } else if let Some(first) = start.take() {
            ranges.push((first, i));
        }
    }
    if let Some(first) = start {
        ranges.push((first, turn.items.len()));
    }
    ranges
}

fn activity_eligible(turn: &Turn, item: &Item) -> bool {
    match item {
        Item::Thinking { text, .. } => !text.trim().is_empty(),
        Item::Tool(_) => !is_plan(item) && !shown_as_question(turn, item),
        _ => false,
    }
}

pub(super) fn activity_summary<'a>(
    turn: &'a Turn,
    start: usize,
    context: Option<RunContext<'_>>,
    views: Option<&ToolCache>,
) -> ActivitySummary<'a> {
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    let end = turn.items[start..]
        .iter()
        .enumerate()
        .position(|(n, item)| {
            !activity_eligible(turn, item) && (!is_plan(item) || Some(start + n) == plan)
        })
        .map_or(turn.items.len(), |n| start + n);
    let (mut calls, mut thinking, mut failed, mut live) = (Vec::new(), 0, 0, false);
    for (index, item) in turn.items[start..end].iter().enumerate() {
        let index = start + index;
        if context.is_some_and(|c| c.hidden(index)) {
            continue;
        }
        match item {
            Item::Thinking { ended, .. } => {
                thinking += 1;
                live |= !ended;
            }
            Item::Tool(tool) if !is_plan(item) => {
                calls.push(tool);
                let mut tool_failed = match (context, views) {
                    (Some(context), Some(views)) => views.failed(
                        Key {
                            item: index,
                            ..context.key
                        },
                        tool,
                    ),
                    _ => tools::failed(&tool.call, tool.result.as_ref()),
                };
                let process =
                    context.and_then(|c| c.transcript.shells.process((c.key.entry, index)));
                let lifetime = context.and_then(|c| {
                    process.and_then(|p| c.transcript.state.shell_processes.get(&p.id))
                });
                let last = process.and_then(|p| p.observations.last());
                let running = if let Some(life) = lifetime {
                    if let Some(ev_protocol::ShellEnd::Exited { exit_code, .. }) = &life.end {
                        tool_failed |= *exit_code != 0;
                    }
                    life.end.is_none()
                } else if let Some(last) = last {
                    tool_failed |= last.exit_code.is_some_and(|code| code != 0);
                    last.running == Some(true)
                } else {
                    tool.result.is_none()
                        || matches!(
                            tools::status(&tool.call, tool.result.as_ref()),
                            tools::Status::Background(_)
                        )
                };
                failed += usize::from(tool_failed);
                live |= running;
            }
            _ => {}
        }
    }
    ActivitySummary {
        calls,
        thinking,
        failed,
        live,
    }
}

pub(super) fn activity_group(
    turn: &Turn,
    context: RunContext<'_>,
    views: Option<&ToolCache>,
) -> bool {
    let summary = activity_summary(turn, context.key.item, Some(context), views);
    summary.calls.len() + summary.thinking >= 2
}

pub(super) struct ActivitySummary<'a> {
    pub calls: Vec<&'a ev_protocol::ToolCallItem>,
    pub thinking: usize,
    pub failed: usize,
    pub live: bool,
}

fn activity_shape(turn: &Turn, context: RunContext<'_>, views: Option<&ToolCache>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::hash::DefaultHasher::new();
    let summary = activity_summary(turn, context.key.item, Some(context), views);
    (summary.thinking, summary.failed, summary.live).hash(&mut hash);
    crate::cards::run_summary_shape(&summary.calls).hash(&mut hash);
    context
        .folds
        .activities
        .contains(&context.key)
        .hash(&mut hash);
    hash.finish()
}

pub(super) fn activity_key(row: Row) -> Option<Key> {
    match row {
        Row::Activity(e, i) | Row::Item(e, i) | Row::Nested(e, i) | Row::Run(e, i) => {
            Some(Key::top(e, i))
        }
        Row::Test(r) => Some(r.key()),
        Row::Diff(r) => Some(Key::top(r.entry, r.item)),
        Row::Child(
            call,
            Step::Activity(e, i) | Step::Item(e, i) | Step::Nested(e, i) | Step::Run(e, i),
        ) => Some(Key::child(call, e, i)),
        _ => None,
    }
}

pub(super) fn activity_header(key: Key) -> Row {
    match key.call {
        Some(call) => Row::Child(call, Step::Activity(key.entry, key.item)),
        None => Row::Activity(key.entry, key.item),
    }
}

fn activity_rows(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    rows: Vec<(Row, u64)>,
    originals: bool,
    from: usize,
    views: Option<&ToolCache>,
) -> Vec<(Row, u64)> {
    // search retains original rows; explicit reveal opens the containing section.
    let mut owners = FxHashMap::default();
    let mut shapes = FxHashMap::default();
    let projected: FxHashSet<_> = rows
        .iter()
        .filter_map(|(row, _)| activity_key(*row).map(|key| (key.call, key.entry)))
        .collect();
    let mut collect = |source: &Transcript, call: Option<(usize, usize)>| {
        if call.is_some_and(|(entry, _)| entry < from) {
            return;
        }
        for (entry, value) in
            source
                .entries
                .iter()
                .enumerate()
                .skip(if call.is_none() { from } else { 0 })
        {
            if !projected.contains(&(call, entry)) {
                continue;
            }
            let Entry::Turn(turn) = value else { continue };
            for (start, end) in activity_ranges(turn) {
                let key = Key {
                    call,
                    entry,
                    item: start,
                };
                let context = RunContext {
                    transcript: source,
                    folds,
                    key,
                    originals,
                };
                // details and attached children do not make a primary item a group.
                if !activity_group(turn, context, views) {
                    continue;
                }
                shapes.insert(key, activity_shape(turn, context, views));
                for item in start..end {
                    owners.insert(Key { item, ..key }, key);
                }
            }
        }
    };
    collect(t, None);
    for (&call, child) in children {
        collect(&child.transcript, Some(call));
    }
    let mut seen = FxHashSet::default();
    let mut out = Vec::with_capacity(rows.len());
    for (row, shape) in rows {
        let parent = match row {
            Row::Child((e, i), _) => owners.get(&Key::top(e, i)).copied(),
            _ => None,
        };
        let own = activity_key(row).and_then(|key| owners.get(&key).copied());
        let mut hidden = false;
        for key in [parent, own].into_iter().flatten() {
            if seen.insert(key) {
                out.push((activity_header(key), shapes[&key]));
            }
            if !originals && folds.activities.contains(&key) {
                hidden = true;
                break;
            }
        }
        if !hidden {
            // group containment uses the same single level as an open tool run.
            let row = if own.is_some() {
                match row {
                    Row::Item(e, i) => Row::Nested(e, i),
                    Row::Child(call, Step::Item(e, i)) => Row::Child(call, Step::Nested(e, i)),
                    Row::Diff(row) => Row::Diff(DiffRow {
                        nested: true,
                        ..row
                    }),
                    Row::Test(row) => Row::Test(TestRow {
                        nested: true,
                        ..row
                    }),
                    row => row,
                }
            } else {
                row
            };
            out.push((row, shape));
        }
    }
    out
}

/// What can change in a row once it is shown: a turn ends or folds, a
/// run grows or opens, a call gets its result or shows it, an approval
/// gets its decision.
pub(super) fn shape_with_originals(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    row: Row,
    views: Option<&ToolCache>,
    originals: bool,
) -> u64 {
    if let Some(Entry::Setup(setup)) = t.entries.get(row_entry(row)) {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        (
            setup.start,
            setup.end,
            setup.failed,
            &setup.commit,
            &setup.path,
            &setup.branch,
            &setup.repository,
            &setup.base_ref,
            setup.error.as_ref().map(|e| (&e.phase, &e.message)),
        )
            .hash(&mut hash);
        folds.setup.contains(&row_entry(row)).hash(&mut hash);
        return hash.finish();
    }
    let Some(Entry::Turn(turn)) = t.entries.get(row_entry(row)) else {
        return 0;
    };
    match row {
        Row::Turn(entry) => {
            u64::from(turn.end.is_some()) | u64::from(folds.open.contains(&entry)) << 1
        }
        Row::Activity(entry, item) => activity_shape(
            turn,
            RunContext {
                transcript: t,
                folds,
                key: Key::top(entry, item),
                originals,
            },
            views,
        ),
        Row::Run(entry, start) => run_shape(t, turn, folds, Key::top(entry, start), originals),
        Row::Plan(entry, item) => plan_shape(turn, folds, Key::top(entry, item)),
        Row::Item(entry, item) | Row::Nested(entry, item) => {
            item_shape(turn, folds, Key::top(entry, item))
        }
        Row::Child(call, step) => children.get(&call).map_or(0, |child| {
            step_shape(&child.transcript, folds, call, step, views, originals)
        }),
        Row::Test(row) => test_facts(turn.items.get(row.item))
            .and_then(|t| t.files.get(row.file))
            .map_or(0, |file| {
                let failed = match row.case {
                    None => file.failed() > 0,
                    Some(case) => file
                        .cases
                        .get(case)
                        .is_some_and(ev_protocol::TestCase::failed),
                };
                u64::from(folds.test_open(row, failed))
            }),
        // relayout gives the streaming rows their own shapes; a diff
        // row's place is part of the row.
        Row::Setup(_)
        | Row::SetupDetails(_)
        | Row::TurnEnd(_)
        | Row::Note(_)
        | Row::Stream(..)
        | Row::Compacting(_)
        | Row::Diff(_)
        | Row::Voice(..) => 0,
    }
}

/// The entry of the turn whose streaming text shows, while the running
/// turn is open and the model streams text.
fn stream_entry(t: &Transcript, folds: &Folds, streamed: &Streamed) -> Option<usize> {
    let entry = t.entries.len().checked_sub(1)?;
    let running = matches!(t.entries.get(entry), Some(Entry::Turn(turn)) if turn.end.is_none());
    (running && !streamed.text.trim().is_empty() && folds.open.contains(&entry)).then_some(entry)
}

/// The streaming rows with their shapes, after parsing what the text
/// added: a row per final block, which never changes, then one for the
/// blocks that may, shaped by the text's length.
pub(super) fn stream_rows(
    t: &Transcript,
    folds: &Folds,
    streamed: &Streamed,
    growing: &mut Growing,
) -> Vec<(Row, u64)> {
    let Some(entry) = stream_entry(t, folds, streamed) else {
        return Vec::new();
    };
    growing.update(&streamed.text);
    let [kept, tail] = growing.parts();
    // only source toggles can change a settled diagram's height.
    let source_key = if folds.sources.is_empty() {
        None
    } else {
        stream_key(t)
    };
    let sources = |blocks: &[Block]| {
        source_key.map_or(0, |key| {
            markdown::diagram_hashes(blocks)
                .into_iter()
                .filter(|&hash| folds.sources.contains(&(key, hash)))
                .fold(0, |shape, hash| shape ^ hash)
        })
    };
    if stream_key(t).is_some_and(|key| !folds.text_full(key)) {
        return vec![(
            Row::Stream(entry, usize::MAX),
            streamed.text.len() as u64 ^ sources(kept) ^ sources(tail),
        )];
    }
    let mut rows = Vec::with_capacity(kept.len() + 1);
    rows.extend(
        (0..kept.len()).map(|part| (Row::Stream(entry, part), sources(&kept[part..=part]))),
    );
    if !tail.is_empty() || rows.is_empty() {
        let shape = streamed.text.len() as u64 ^ sources(tail);
        rows.push((Row::Stream(entry, kept.len()), shape));
    }
    rows
}

/// The rows of the lines being spoken, after every entry, each shaped by
/// its text, which grows as it is spoken.
pub(super) fn voice_rows(t: &Transcript, lines: &[ev_client::VoiceLine]) -> Vec<(Row, u64)> {
    use std::hash::{Hash, Hasher};
    let entry = t.entries.len();
    lines
        .iter()
        .enumerate()
        .map(|(ix, line)| {
            let mut hasher = std::hash::DefaultHasher::new();
            (&line.role, &line.text).hash(&mut hasher);
            (Row::Voice(entry, ix), hasher.finish())
        })
        .collect()
}

/// The key the streaming text's message will have once it lands, so that
/// a diagram shown as source while streaming stays so.
pub(super) fn stream_key(t: &Transcript) -> Option<Key> {
    let entry = t.entries.len().checked_sub(1)?;
    match t.entries.get(entry) {
        Some(Entry::Turn(turn)) => Some(Key::top(entry, turn.items.len())),
        _ => None,
    }
}

fn step_shape(
    t: &Transcript,
    folds: &Folds,
    call: (usize, usize),
    step: Step,
    views: Option<&ToolCache>,
    originals: bool,
) -> u64 {
    let (Step::Activity(entry, item)
    | Step::Run(entry, item)
    | Step::Item(entry, item)
    | Step::Nested(entry, item)
    | Step::Plan(entry, item)) = step
    else {
        return 0;
    };
    let Some(Entry::Turn(turn)) = t.entries.get(entry) else {
        return 0;
    };
    let key = Key::child(call, entry, item);
    match step {
        Step::Activity(..) => activity_shape(
            turn,
            RunContext {
                transcript: t,
                folds,
                key,
                originals,
            },
            views,
        ),
        Step::Run(..) => run_shape(t, turn, folds, key, originals),
        Step::Plan(..) => plan_shape(turn, folds, key),
        _ => item_shape(turn, folds, key),
    }
}

/// A plan changes with every plan call, and when it opens or folds.
fn plan_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    turn.plan().hash(&mut hasher);
    folds.plan_open(turn, key).hash(&mut hasher);
    hasher.finish()
}

fn run_shape(t: &Transcript, turn: &Turn, folds: &Folds, key: Key, originals: bool) -> u64 {
    let context = RunContext {
        transcript: t,
        folds,
        key,
        originals,
    };
    let end = run_end_with(context, turn);
    let done = turn.items[key.item..end]
        .iter()
        .enumerate()
        .filter(|(index, i)| {
            !context.hidden(key.item + index)
                && matches!(i, Item::Tool(tool) if !tool.is_plan() && tool.result.is_some())
        })
        .count();
    let open = folds.runs.contains(&key);
    (end as u64) << 32 | (done as u64) << 1 | u64::from(open)
}

fn item_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    match turn.items.get(key.item) {
        Some(Item::Tool(tool)) => {
            // a spawn card's height follows its delegation's text.
            let text = if tool.call.name == "subagent" {
                use std::hash::{Hash, Hasher};
                let mut hash = std::hash::DefaultHasher::new();
                tool.result.as_ref().map(|r| &r.text).hash(&mut hash);
                hash.finish() & !127
            } else {
                0
            };
            text | (0..3).fold(0, |bits, section| {
                bits | (u64::from(folds.mcp_sections.contains(&(key, section))) << (4 + section))
            }) | u64::from(tool.result.is_some())
                | u64::from(folds.calls.contains(&key)) << 1
                | u64::from(folds.full.contains(&key)) << 2
                | u64::from(folds.raw.contains(&key)) << 3
        }
        Some(Item::Approval { decision, .. }) => {
            u64::from(decision.is_some()) | u64::from(folds.full.contains(&key)) << 1
        }
        Some(Item::Question { answer, .. }) => {
            u64::from(answer.is_some()) | u64::from(folds.calls.contains(&key)) << 1
        }
        Some(Item::User { .. }) => u64::from(folds.full.contains(&key)),
        Some(Item::Thinking {
            text,
            ended,
            interrupted,
            truncated,
            ..
        }) => {
            let open = folds.calls.contains(&key);
            u64::from(open)
                | (u64::from(*ended) << 1)
                | (u64::from(*interrupted) << 2)
                | (u64::from(*truncated) << 3)
                | if open { (text.len() as u64) << 4 } else { 0 }
        }
        Some(Item::Memory { .. }) => u64::from(folds.calls.contains(&key)),
        // a diagram shown as source is as tall as its source.
        Some(Item::Assistant { .. }) => folds.sources.iter().filter(|(k, _)| *k == key).fold(
            u64::from(folds.text_full(key)) | (u64::from(folds.latest == Some(key)) << 1),
            |shape, &(_, hash)| shape ^ hash,
        ),
        _ => 0,
    }
}

pub(super) fn row_entry(row: Row) -> usize {
    match row {
        Row::Setup(e)
        | Row::SetupDetails(e)
        | Row::Turn(e)
        | Row::Item(e, _)
        | Row::Activity(e, _)
        | Row::Run(e, _)
        | Row::Nested(e, _)
        | Row::Plan(e, _)
        | Row::TurnEnd(e)
        | Row::Note(e)
        | Row::Stream(e, _)
        | Row::Compacting(e)
        | Row::Voice(e, _)
        | Row::Child((e, _), _)
        | Row::Test(TestRow { entry: e, .. })
        | Row::Diff(DiffRow { entry: e, .. }) => e,
    }
}

#[cfg(test)]
mod tests;
