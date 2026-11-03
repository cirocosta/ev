//! Activity sections: the runs of thinking and tool calls a turn folds
//! under one header, and the rows that header owns.

use std::collections::HashMap;

use ev_protocol::{Entry, Item, Transcript, Turn};
use rustc_hash::{FxHashMap, FxHashSet};

use super::{
    DiffRow, Folds, Row, RunContext, Step, TestRow, ToolCache, first_plan, is_plan,
    shown_as_question,
};
use crate::session::Key;
use crate::subagent::Child;
use crate::tools;

/// source ranges, not rendered rows, define counts and stable first-item keys.
pub(in crate::session) fn activity_ranges(turn: &Turn) -> Vec<(usize, usize)> {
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

pub(in crate::session) fn activity_summary<'a>(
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

pub(in crate::session) fn activity_group(
    turn: &Turn,
    context: RunContext<'_>,
    views: Option<&ToolCache>,
) -> bool {
    let summary = activity_summary(turn, context.key.item, Some(context), views);
    summary.calls.len() + summary.thinking >= 2
}

pub(in crate::session) struct ActivitySummary<'a> {
    pub calls: Vec<&'a ev_protocol::ToolCallItem>,
    pub thinking: usize,
    pub failed: usize,
    pub live: bool,
}

pub(super) fn activity_shape(
    turn: &Turn,
    context: RunContext<'_>,
    views: Option<&ToolCache>,
) -> u64 {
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

pub(in crate::session) fn activity_key(row: Row) -> Option<Key> {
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
