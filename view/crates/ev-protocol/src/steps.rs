//! The steps of a turn in time: model calls, tool runs, and the waits
//! between them. Logs from newer servers time each step; for older ones
//! the steps are inferred from when messages were recorded.

use crate::event::{ModelCall, Time};
use crate::transcript::{Item, Note, Turn};

/// What a step of a turn spent its time on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum StepKind {
    /// Waiting for the model to answer.
    Model,
    /// Running a tool call.
    Tool,
    /// Waiting for a decision on an approval.
    Approval,
    /// A tool call that waited for the calls before it.
    Queued,
    /// Summarizing older messages.
    Compact,
}

/// One stretch of a turn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Step {
    pub kind: StepKind,
    pub start: Time,
    pub end: Time,
    /// The turn item it stands for: the tool call, the approval, or the
    /// first item of the model's answer.
    pub item: Option<usize>,
    /// The model call, when the server recorded it.
    pub call: Option<ModelCall>,
}

impl Step {
    pub fn ms(&self) -> i64 {
        (self.end - self.start).num_milliseconds().max(0)
    }
}

/// Steps shorter than this are noise from rounding, not work.
const MIN_MS: i64 = 20;

impl Turn {
    /// The turn's end, or `now` while it runs.
    pub fn end_time(&self, now: Time) -> Time {
        self.end.as_ref().map_or(now, |(time, _)| *time)
    }

    /// The steps of the turn, ordered by start. Tool calls that ran at
    /// once, such as parallel subagents, overlap.
    pub fn steps(&self, now: Time) -> Vec<Step> {
        let end = self.end_time(now);
        let mut steps = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            match item {
                Item::Tool(tool) => {
                    let after = previous_call(self, index, end).filter(|_| tool.child.is_none());
                    tool_steps(self, index, end, after, &mut steps);
                }
                Item::Note(Note::Compact {
                    call: Some(call), ..
                }) => steps.push(Step {
                    kind: StepKind::Compact,
                    start: call.start,
                    end: call.end(),
                    item: Some(index),
                    call: Some(*call),
                }),
                _ => {}
            }
        }
        if self.calls.iter().any(|c| c.call.is_some()) {
            measured_model(self, &mut steps);
        } else {
            inferred_model(self, end, &mut steps);
        }
        steps.retain(|s| s.ms() >= MIN_MS || s.kind == StepKind::Tool);
        steps.sort_by_key(|s| (s.start, s.kind));
        steps
    }
}

/// The approval of the call at `index`, with its start and end.
fn approval_of(turn: &Turn, index: usize, end: Time) -> Option<(usize, Time, Time)> {
    let Some(Item::Tool(tool)) = turn.items.get(index) else {
        return None;
    };
    turn.items
        .iter()
        .enumerate()
        .find_map(|(at, item)| match item {
            Item::Approval {
                time,
                approval,
                decided,
                ..
            } if approval.call_id == tool.call.id => {
                Some((at, *time, decided.unwrap_or(end).min(end)))
            }
            _ => None,
        })
}

/// When the call before the one at `index`, from the same message, ended:
/// calls run one after another, but older logs only say when each was
/// asked for and when its result arrived.
fn previous_call(turn: &Turn, index: usize, end: Time) -> Option<Time> {
    let (Some(Item::Tool(tool)), Some(Item::Tool(before))) =
        (turn.items.get(index), turn.items.get(index.checked_sub(1)?))
    else {
        return None;
    };
    (before.time == tool.time).then(|| before.result.as_ref().map_or(end, |r| r.time))
}

fn tool_steps(turn: &Turn, index: usize, end: Time, after: Option<Time>, out: &mut Vec<Step>) {
    let Some(Item::Tool(tool)) = turn.items.get(index) else {
        return;
    };
    let approval = approval_of(turn, index, end);
    if let Some((at, from, to)) = approval {
        out.push(Step {
            kind: StepKind::Approval,
            start: from,
            end: to,
            item: Some(at),
            call: None,
        });
    }
    let run = tool.result.as_ref().and_then(|r| r.run);
    let (start, finish) = if let Some(run) = run {
        (run.start, run.end())
    } else {
        let finished = tool.result.as_ref().map_or(end, |r| r.time).min(end);
        let asked = after.map_or(tool.time, |a| a.max(tool.time));
        let start = approval.map_or(asked, |(_, _, to)| to.max(asked));
        (start.min(finished), finished)
    };
    // a measured run that started later than its call waited its turn.
    let waited_from = approval.map_or(tool.time, |(_, _, to)| to);
    if run.is_some() && waited_from < start {
        out.push(Step {
            kind: StepKind::Queued,
            start: waited_from,
            end: start,
            item: Some(index),
            call: None,
        });
    }
    out.push(Step {
        kind: StepKind::Tool,
        start,
        end: finish,
        item: Some(index),
        call: None,
    });
}

fn measured_model(turn: &Turn, out: &mut Vec<Step>) {
    for response in &turn.calls {
        let Some(call) = response.call else { continue };
        out.push(Step {
            kind: StepKind::Model,
            start: call.start,
            end: call.end(),
            item: response.item,
            call: Some(call),
        });
    }
}

/// Without recorded calls, the model had the time no tool or approval
/// took; each stretch is the call answered at its end.
fn inferred_model(turn: &Turn, end: Time, out: &mut Vec<Step>) {
    let mut busy: Vec<(Time, Time)> = out.iter().map(|s| (s.start, s.end)).collect();
    busy.sort();
    let mut gaps = Vec::new();
    let mut cursor = turn.start;
    for (from, to) in busy {
        if from > cursor {
            gaps.push((cursor, from));
        }
        cursor = cursor.max(to);
    }
    if end > cursor {
        gaps.push((cursor, end));
    }
    for (start, finish) in gaps {
        // the answer recorded at, or just after, the end of the gap.
        let item = turn
            .calls
            .iter()
            .find(|r| r.time >= start && r.time <= finish + chrono::Duration::seconds(1))
            .and_then(|r| r.item);
        out.push(Step {
            kind: StepKind::Model,
            start,
            end: finish,
            item,
            call: None,
        });
    }
}
