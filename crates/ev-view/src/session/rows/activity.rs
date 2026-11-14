//! Activity sections: the stretches of thinking and tool calls a turn folds
//! under one header, and the rows that header owns.

use std::collections::HashMap;

use ev_protocol::{Entry, Item, ToolCallItem, Transcript, Turn};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    ActivityContext, DiffRow, Folds, Row, Step, TestRow, ToolCache, first_plan, is_plan,
    shown_as_question,
};
use crate::session::Key;
use crate::subagent::Child;
use crate::tools;

/// source ranges, not rendered rows, define counts and stable first-item keys.
/// every layout walks them, so they come one at a time.
pub(in crate::session) fn activity_ranges(turn: &Turn) -> impl Iterator<Item = (usize, usize)> {
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    let mut items = turn.items.iter().enumerate();
    std::iter::from_fn(move || {
        let mut start = None;
        for (i, item) in items.by_ref() {
            // later plan updates have no row and do not end a section.
            if is_plan(item) && Some(i) != plan {
                continue;
            }
            if activity_eligible(turn, item) {
                start.get_or_insert(i);
            } else if let Some(first) = start {
                return Some((first, i));
            }
        }
        start.map(|first| (first, turn.items.len()))
    })
}

fn activity_eligible(turn: &Turn, item: &Item) -> bool {
    match item {
        Item::Thinking { text, .. } => !text.trim().is_empty(),
        Item::Tool(tool) => {
            tool.call.name != "session_send" && !is_plan(item) && !shown_as_question(turn, item)
        }
        _ => false,
    }
}

fn activity_end(turn: &Turn, start: usize) -> usize {
    // finding the plan scans the turn: only a plan item needs it.
    let at_plan = |n| first_plan(turn) == Some(n) && turn.plan().is_some();
    turn.items[start..]
        .iter()
        .enumerate()
        .position(|(n, item)| {
            !activity_eligible(turn, item) && (!is_plan(item) || at_plan(start + n))
        })
        .map_or(turn.items.len(), |n| start + n)
}

pub(in crate::session) fn activity_summary<'a>(
    turn: &'a Turn,
    context: ActivityContext<'_>,
    views: &ToolCache,
) -> ActivitySummary<Vec<&'a ToolCallItem>> {
    summarize(turn, context, views, Vec::new(), Vec::push)
}

/// walks the items a section shows, handing each call to `add`: a header
/// collects them, a layout only hashes what the header says of them.
fn summarize<'a, Calls>(
    turn: &'a Turn,
    context: ActivityContext<'_>,
    views: &ToolCache,
    mut calls: Calls,
    add: impl Fn(&mut Calls, &'a ToolCallItem),
) -> ActivitySummary<Calls> {
    let start = context.key.item;
    let end = activity_end(turn, start);
    let (mut thinking, mut failed, mut live) = (0, 0, false);
    let mut last = None;
    for (index, item) in turn.items[start..end].iter().enumerate() {
        let index = start + index;
        if context.hidden(index) {
            continue;
        }
        match item {
            Item::Thinking { ended, .. } => {
                thinking += 1;
                live |= !ended;
            }
            Item::Tool(tool) if !is_plan(item) => {
                add(&mut calls, tool);
                last = Some(Key {
                    item: index,
                    ..context.key
                });
                let mut tool_failed = views.failed(
                    Key {
                        item: index,
                        ..context.key
                    },
                    tool,
                );
                let transcript = context.transcript;
                let process = transcript.shells.process((context.key.entry, index));
                let lifetime = process.and_then(|p| transcript.state.shell_processes.get(&p.id));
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
        last,
        thinking,
        failed,
        live,
    }
}

/// counts shown items without reading tool results: a section holds only
/// thinking, calls and later plan updates.
pub(in crate::session) fn activity_group(turn: &Turn, context: ActivityContext<'_>) -> bool {
    let start = context.key.item;
    (start..activity_end(turn, start))
        .filter(|&item| !context.hidden(item) && !is_plan(&turn.items[item]))
        .count()
        >= 2
}

/// What a section's header shows; `Calls` is what its calls were gathered into.
pub(in crate::session) struct ActivitySummary<Calls> {
    pub calls: Calls,
    /// The key of the call whose preview the group header repeats.
    pub last: Option<Key>,
    pub thinking: usize,
    pub failed: usize,
    pub live: bool,
}

pub(super) fn activity_shape(turn: &Turn, context: ActivityContext<'_>, views: &ToolCache) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::hash::DefaultHasher::new();
    let calls = crate::cards::GroupShape::default();
    let summary = summarize(turn, context, views, calls, crate::cards::GroupShape::add);
    (summary.thinking, summary.failed, summary.live).hash(&mut hash);
    summary.calls.hash(&mut hash);
    context
        .folds
        .activities
        .contains(&context.key)
        .hash(&mut hash);
    hash.finish()
}

pub(in crate::session) fn activity_key(row: Row) -> Option<Key> {
    match row {
        Row::Activity(e, i) | Row::Item(e, i) | Row::Nested(e, i) => Some(Key::top(e, i)),
        Row::Test(r) => Some(r.key()),
        Row::Diff(r) => Some(Key::top(r.entry, r.item)),
        Row::Child(call, Step::Activity(e, i) | Step::Item(e, i) | Step::Nested(e, i)) => {
            Some(Key::child(call, e, i))
        }
        _ => None,
    }
}

pub(in crate::session) fn activity_header(key: Key) -> Row {
    match key.call {
        Some(call) => Row::Child(call, Step::Activity(key.entry, key.item)),
        None => Row::Activity(key.entry, key.item),
    }
}

pub(super) fn activity_rows(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    rows: Vec<(Row, u64)>,
    originals: bool,
    from: usize,
    views: &ToolCache,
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
                let context = ActivityContext {
                    transcript: source,
                    folds,
                    key,
                    originals,
                };
                // details and attached children do not make a primary item a group.
                if !activity_group(turn, context) {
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
            // a section indents what it holds by one level.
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
