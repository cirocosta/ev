//! The shape of a row: what can change in it once it is shown, so that
//! only rows whose shape changed are measured again.

use std::collections::HashMap;

use ev_protocol::{Entry, Item, Transcript, Turn};

use super::activity::activity_shape;
use super::{ActivityContext, Folds, Row, Step, ToolCache, row_entry, test_facts};
use crate::session::Key;
use crate::subagent::Child;

/// What can change in a row once it is shown: a turn ends or folds, a
/// section grows or folds, a call gets its result or shows it, an approval
/// gets its decision.
pub(in crate::session) fn row_shape(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    row: Row,
    views: &ToolCache,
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
    if let Some(Entry::Note(ev_protocol::Note::PeerMail { delivered, .. })) =
        t.entries.get(row_entry(row))
    {
        return u64::from(*delivered)
            | (u64::from(folds.full.contains(&Key::top(row_entry(row), 0))) << 1);
    }
    if let Some(Entry::Note(ev_protocol::Note::PeerMailHistory { .. })) =
        t.entries.get(row_entry(row))
    {
        return u64::from(folds.full.contains(&Key::top(row_entry(row), 0)));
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
            ActivityContext {
                transcript: t,
                folds,
                key: Key::top(entry, item),
                originals,
            },
            views,
        ),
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

fn step_shape(
    t: &Transcript,
    folds: &Folds,
    call: (usize, usize),
    step: Step,
    views: &ToolCache,
    originals: bool,
) -> u64 {
    if let Step::Note(entry) = step {
        let key = Key::child(call, entry, 0);
        return match t.entries.get(entry) {
            Some(Entry::Note(ev_protocol::Note::PeerMail { delivered, .. })) => {
                u64::from(*delivered) | (u64::from(folds.full.contains(&key)) << 1)
            }
            Some(Entry::Note(ev_protocol::Note::PeerMailHistory { .. })) => {
                u64::from(folds.full.contains(&key))
            }
            _ => 0,
        };
    }
    let (Step::Activity(entry, item)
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
            ActivityContext {
                transcript: t,
                folds,
                key,
                originals,
            },
            views,
        ),
        Step::Plan(..) => plan_shape(turn, folds, key),
        _ => item_shape(turn, folds, key),
    }
}

/// A plan changes with every plan call, and when it opens or folds.
pub(super) fn plan_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    turn.plan().hash(&mut hasher);
    folds.plan_open(turn, key).hash(&mut hasher);
    hasher.finish()
}

pub(super) fn item_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    match turn.items.get(key.item) {
        Some(Item::Tool(tool)) => {
            // a spawn card's height follows its delegation's text.
            let text = if tool.call.name == ev_protocol::SUBAGENT_TOOL {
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
        Some(Item::Note(ev_protocol::Note::PeerMail { delivered, .. })) => {
            u64::from(*delivered) | (u64::from(folds.full.contains(&key)) << 1)
        }
        Some(Item::Note(ev_protocol::Note::PeerMailHistory { .. })) => {
            u64::from(folds.full.contains(&key))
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
