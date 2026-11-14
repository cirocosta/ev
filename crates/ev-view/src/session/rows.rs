//! The rows of the transcript list: which rows the entries show, given
//! what the reader opened or folded, and the shape of each, which changes
//! when its row needs measuring again.

use std::collections::HashMap;

use ev_protocol::{Entry, Item, Streamed, Transcript, Turn};

use super::Key;
use crate::diff;
use crate::markdown::{self, Block, Growing};
use crate::subagent::Child;
use crate::tools;

mod activity;
mod cache;
mod folds;
mod paths;
mod shape;

use activity::Grouping;
pub(super) use activity::{
    activity_group, activity_header, activity_key, activity_ranges, activity_summary,
};
pub(crate) use cache::ToolCache;
pub(super) use cache::{ToolView, tool_view};
pub(crate) use folds::Folds;
pub(super) use shape::row_shape;

#[cfg(test)]
pub(super) use tests::{inspected_tool_view, rows_with, shape};

/// A row inside one turn: an item, an activity section, or an item inside
/// an open section.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Step {
    Item(usize, usize),
    Activity(usize, usize),
    /// An activity item inside an open group.
    Nested(usize, usize),
    /// The turn's plan, where its first plan call is.
    Plan(usize, usize),
    /// A note recorded between a child's turns.
    Note(usize),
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
    /// An activity item inside an open group.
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
    /// The call shows inside an open activity section.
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
    /// The call shows inside an open activity section.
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
pub(super) struct ActivityContext<'a> {
    pub(super) transcript: &'a Transcript,
    pub(super) folds: &'a Folds,
    pub(super) key: Key,
    pub(super) originals: bool,
}

impl ActivityContext<'_> {
    pub(super) fn hidden(self, item: usize) -> bool {
        super::terminal::consumed(
            self.transcript,
            self.folds,
            Key { item, ..self.key },
            self.originals,
        )
    }
}

/// The steps of one turn into `steps`, which it clears first: its items,
/// with the plan at its first call.
fn turn_steps(turn: &Turn, entry: usize, steps: &mut Vec<Step>) {
    steps.clear();
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    for (item, value) in turn.items.iter().enumerate() {
        if Some(item) == plan {
            steps.push(Step::Plan(entry, item));
        } else if !is_plan(value)
            && !matches!(
                value,
                Item::Note(ev_protocol::Note::ForkCreated {
                    anchor: Some(_),
                    ..
                })
            )
            && !shown_as_question(turn, value)
            && !matches!(value, Item::Thinking { text, .. } if text.trim().is_empty())
        {
            steps.push(Step::Item(entry, item));
        }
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
        let position = steps.iter().rposition(|step| match step {
            Step::Item(_, i) | Step::Plan(_, i) => i == anchor,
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
fn child_steps(t: &Transcript, folds: &Folds, call: (usize, usize), originals: bool) -> Vec<Step> {
    let mut all = Vec::new();
    let mut steps = Vec::new();
    for (entry, e) in t.entries.iter().enumerate() {
        if matches!(
            e,
            Entry::Note(
                ev_protocol::Note::PeerMail { .. }
                    | ev_protocol::Note::PeerMailHistory { .. }
                    | ev_protocol::Note::ModeTransition { .. }
            )
        ) {
            all.push(Step::Note(entry));
            continue;
        }
        let Entry::Turn(turn) = e else { continue };
        turn_steps(turn, entry, &mut steps);
        for &step in &steps {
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

/// The rows of the entries from `from` on, with the diffs of `views`,
/// without sections.
#[cfg(test)]
fn project_rows(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
) -> Vec<Row> {
    let rows = project(t, folds, children, views, from, originals, None);
    rows.into_iter().map(|(row, _)| row).collect()
}

/// The rows of the entries from `from` on, with the diffs of `views`, and
/// with the headers and nesting of the sections of `grouping`. Only a
/// header has its shape yet; the other rows have zero.
fn project(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
    mut grouping: Option<&mut Grouping<'_>>,
) -> Vec<(Row, u64)> {
    // about as many rows as the last layout from here, and some it may
    // have gained: growing to diff.relayout's 9600 rows took 10 copies.
    let (last, count) = views.rows.get();
    let mut rows = Vec::with_capacity(if last == from { count + count / 8 } else { 0 });
    let mut steps = Vec::new();
    let cwd = &t.state.session.cwd;
    for (entry, e) in t.entries.iter().enumerate().skip(from) {
        let turn = match e {
            Entry::Turn(turn) => turn,
            Entry::Setup(_) => {
                rows.push((Row::Setup(entry), 0));
                if folds.setup.contains(&entry) {
                    rows.push((Row::SetupDetails(entry), 0));
                }
                continue;
            }
            Entry::Note(_) => {
                rows.push((Row::Note(entry), 0));
                continue;
            }
        };
        rows.push((Row::Turn(entry), 0));
        if !folds.open.contains(&entry) {
            if turn
                .end
                .as_ref()
                .is_some_and(|(_, end)| end.reason == ev_protocol::EndReason::Compaction)
            {
                rows.push((Row::TurnEnd(entry), 0));
            }
            continue;
        }
        turn_steps(turn, entry, &mut steps);
        if let Some(grouping) = grouping.as_deref_mut() {
            grouping.enter(entry);
        }
        for &step in &steps {
            match step {
                Step::Plan(e, i) => rows.push((Row::Plan(e, i), 0)),
                Step::Item(e, i) => {
                    if super::terminal::consumed(t, folds, Key::top(e, i), originals) {
                        continue;
                    }
                    // only thinking and calls fall in sections.
                    let place = (grouping.as_deref_mut())
                        .filter(|_| matches!(turn.items[i], Item::Thinking { .. } | Item::Tool(_)))
                        .map(|g| g.place(Key::top(e, i), &mut rows));
                    // a folded section hides what it holds, children too.
                    let Some(nested) = place.unwrap_or(Some(false)) else {
                        continue;
                    };
                    // a section indents what it holds by one level.
                    let row = if nested {
                        Row::Nested(e, i)
                    } else {
                        Row::Item(e, i)
                    };
                    rows.push((row, 0));
                    tool_detail_rows(turn, folds, views, (e, i), cwd, nested, &mut rows);
                    let child = children.get(&(e, i));
                    if let Some(child) = child.filter(|_| folds.calls.contains(&Key::top(e, i))) {
                        for mut step in child_steps(&child.transcript, folds, (e, i), originals) {
                            if let (Step::Item(ce, ci), Some(g)) = (step, grouping.as_deref_mut()) {
                                match g.place(Key::child((e, i), ce, ci), &mut rows) {
                                    None => continue,
                                    Some(true) => step = Step::Nested(ce, ci),
                                    Some(false) => {}
                                }
                            }
                            rows.push((Row::Child((e, i), step), 0));
                        }
                    }
                }
                // a turn's steps are its items and its plan.
                Step::Activity(..) | Step::Nested(..) | Step::Note(..) | Step::Empty => {}
            }
        }
        if turn.end.is_some() {
            rows.push((Row::TurnEnd(entry), 0));
        }
    }
    views.rows.set((from, rows.len()));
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
    rows: &mut Vec<(Row, u64)>,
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
        rows.push((Row::Test(row), 0));
        if folds.test_open(row, f.failed() > 0) {
            rows.extend((0..f.cases.len()).map(|case| {
                let row = TestRow {
                    case: Some(case),
                    ..row
                };
                (Row::Test(row), 0)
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
    rows: &mut Vec<(Row, u64)>,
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
        let row = DiffRow {
            entry,
            item,
            nested,
            line,
            edge: diff::Edge {
                first: n == 0,
                last: n + 1 == total,
            },
        };
        (Row::Diff(row), 0)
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
    for (entry, item, turn, tool) in t.spawned() {
        let Some(child) = &tool.child else { continue };
        let durable = t.state.delegations.iter().find(|d| d.call == tool.call.id);
        if durable.is_none()
            && t.state
                .delegations
                .iter()
                .any(|d| child.session.starts_with(&d.child) || d.child.starts_with(&child.session))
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
    wanted
}

/// Whether a step of a child sits tight against the step before it.
pub(super) fn step_quiet(t: &Transcript, step: Step) -> bool {
    match step {
        Step::Item(e, i) => matches!(t.item(e, i), Some(Item::Tool(_) | Item::Approval { .. })),
        Step::Activity(..) | Step::Nested(..) | Step::Empty => true,
        Step::Plan(..) | Step::Note(..) => false,
    }
}

/// display projection uses a single activity disclosure.
pub(super) fn shaped_rows(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
) -> Vec<(Row, u64)> {
    let grouping = &mut Grouping::new(t, folds, children, originals, views);
    let mut rows = project(t, folds, children, views, from, originals, Some(grouping));
    for (row, shape) in &mut rows {
        // headers come with theirs.
        if !matches!(row, Row::Activity(..) | Row::Child(_, Step::Activity(..))) {
            *shape = row_shape(t, folds, children, *row, views, originals);
        }
    }
    rows
}

/// The blocks a collapsed answer draws as it streams. A column keeps
/// 10 px between blocks, so the disclosure's 240 px fold falls within
/// these whatever their heights, and these alone overflow it.
pub(super) const PREVIEW_BLOCKS: usize = 26;
const _: () = assert!(25. * markdown::column::GAP >= crate::cards::disclosure::CAP);

/// The entry of the turn whose streaming text shows, while the running
/// turn is open and the model streams text.
fn stream_entry(t: &Transcript, folds: &Folds, streamed: &Streamed) -> Option<usize> {
    let entry = t.entries.len().checked_sub(1)?;
    let running = matches!(t.entries.get(entry), Some(Entry::Turn(turn)) if turn.end.is_none());
    (running && !streamed.text.trim().is_empty() && folds.open.contains(&entry)).then_some(entry)
}

/// The streaming rows with their shapes, after parsing what the text
/// added: a row per final block, which never changes, then one for the
/// blocks that may, shaped by the text's length; or one for the preview.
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
            preview_shape(kept, tail) ^ sources(kept) ^ sources(tail),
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

/// What a collapsed answer shows as it streams: the blocks that reach
/// its fold, and the diagrams of the whole message, which share a scale.
/// Text that lands below the fold leaves it unchanged.
fn preview_shape(kept: &[Block], tail: &[Block]) -> u64 {
    use std::fmt::Write as _;
    use std::hash::Hasher as _;
    // blocks have no `Hash`; their debug text says what they draw.
    struct Hashing(std::hash::DefaultHasher);
    impl std::fmt::Write for Hashing {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            self.0.write(text.as_bytes());
            Ok(())
        }
    }
    let mut hashing = Hashing(std::hash::DefaultHasher::new());
    for block in kept.iter().chain(tail).take(PREVIEW_BLOCKS) {
        let _ = write!(hashing, "{block:?}");
    }
    for part in [kept, tail] {
        for hash in markdown::diagram_hashes(part) {
            hashing.0.write_u64(hash);
        }
    }
    hashing.0.finish()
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

pub(super) fn row_entry(row: Row) -> usize {
    match row {
        Row::Setup(e)
        | Row::SetupDetails(e)
        | Row::Turn(e)
        | Row::Item(e, _)
        | Row::Activity(e, _)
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
mod incremental_tests;
#[cfg(test)]
mod tests;
