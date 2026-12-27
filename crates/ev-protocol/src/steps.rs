//! The steps of a turn in time: model calls, tool runs, and the waits
//! between them. Logs from newer servers time each step; for older ones
//! the steps are inferred from when messages were recorded.

use rustc_hash::FxHashMap;

use crate::event::{ModelCall, Time};
use crate::transcript::{Item, Note, ToolCallItem, Turn};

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
    /// The steps of the turn, ordered by start. Tool calls that ran at
    /// once, such as parallel subagents, overlap.
    pub fn steps(&self, now: Time) -> Vec<Step> {
        let end = self.end_time(now);
        let mut approvals = FxHashMap::default();
        for (index, item) in self.items.iter().enumerate() {
            if let Item::Approval {
                time,
                approval,
                decided,
                ..
            } = item
            {
                approvals.entry(approval.call_id.as_str()).or_insert((
                    index,
                    *time,
                    decided.unwrap_or(end).min(end),
                ));
            }
        }
        let mut steps = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            match item {
                Item::Tool(tool) => {
                    let after = previous_call(self, index, end).filter(|_| tool.child.is_none());
                    let approval = approvals.get(tool.call.id.as_str()).copied();
                    tool_steps(tool, index, end, after, approval, &mut steps);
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

fn tool_steps(
    tool: &ToolCallItem,
    index: usize,
    end: Time,
    after: Option<Time>,
    approval: Option<(usize, Time, Time)>,
    out: &mut Vec<Step>,
) {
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
    let mut responses = turn.calls.as_slice();
    let chronological = responses.is_sorted_by_key(|response| response.time);
    let mut emit_gap = |start, finish| {
        // the answer recorded at, or just after, the end of the gap.
        let response = if chronological {
            // gaps start in order; an earlier response cannot match again.
            while let [first, rest @ ..] = responses {
                if first.time >= start {
                    break;
                }
                responses = rest;
            }
            responses
                .first()
                .filter(|r| r.time <= finish + chrono::Duration::seconds(1))
        } else {
            // preserve the first matching record when timestamps go backward.
            responses
                .iter()
                .find(|r| r.time >= start && r.time <= finish + chrono::Duration::seconds(1))
        };
        let item = response.and_then(|r| r.item);
        out.push(Step {
            kind: StepKind::Model,
            start,
            end: finish,
            item,
            call: None,
        });
    };
    let mut cursor = turn.start;
    for (from, to) in busy {
        if from > cursor {
            emit_gap(cursor, from);
        }
        cursor = cursor.max(to);
    }
    if end > cursor {
        emit_gap(cursor, end);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transcript::Response;

    fn time(ms: i64) -> Time {
        chrono::DateTime::from_timestamp_millis(ms)
            .unwrap()
            .fixed_offset()
    }

    #[test]
    fn tool_steps_use_the_first_approval_and_clip_it_to_the_turn() {
        let approval = |start, decided| Item::Approval {
            time: time(start),
            approval: crate::Approval {
                call_id: "tool".into(),
                ..Default::default()
            },
            decision: None,
            decided: Some(time(decided)),
        };
        let turn = Turn {
            id: String::new(),
            human_shell: false,
            start: time(0),
            end: None,
            items: vec![
                Item::Tool(ToolCallItem {
                    message_seq: 0,
                    time: time(0),
                    call: crate::ToolCall {
                        id: "tool".into(),
                        ..Default::default()
                    },
                    result: None,
                    recorded_approval: None,
                    human_shell: false,
                    child: None,
                }),
                approval(2000, 12_000),
                approval(1000, 3000),
            ],
            calls: vec![],
            prompts: 0..0,
        };
        let steps = turn.steps(time(10_000));
        let approvals: Vec<_> = steps
            .iter()
            .filter(|step| step.kind == StepKind::Approval)
            .map(|step| (step.item, step.start, step.end))
            .collect();
        assert_eq!(approvals, [(Some(1), time(2000), time(10_000))]);
    }

    #[test]
    fn inferred_gaps_preserve_unusual_intervals() {
        type Intervals = &'static [(i64, i64)];
        let cases: &[(Intervals, Intervals)] = &[
            (&[], &[(0, 10_000)]),
            (&[(4000, 6000), (2000, 5000)], &[(0, 2000), (6000, 10_000)]),
            (&[(-2000, 1000), (9000, 12_000)], &[(1000, 9000)]),
            (&[(12_000, 14_000)], &[(0, 12_000)]),
            (&[(4000, 2000)], &[(0, 4000), (2000, 10_000)]),
            (&[(2000, 8000), (4000, 3000)], &[(0, 2000), (8000, 10_000)]),
        ];
        for &(busy, expected) in cases {
            let mut out: Vec<_> = busy
                .iter()
                .map(|&(start, end)| Step {
                    kind: StepKind::Tool,
                    start: time(start),
                    end: time(end),
                    item: None,
                    call: None,
                })
                .collect();
            let original = out.clone();
            let turn = Turn {
                id: String::new(),
                human_shell: false,
                start: time(0),
                end: None,
                items: Vec::new(),
                calls: Vec::new(),
                prompts: 0..0,
            };
            inferred_model(&turn, time(10_000), &mut out);
            assert_eq!(&out[..busy.len()], original);
            let gaps: Vec<_> = out[busy.len()..]
                .iter()
                .map(|s| (s.start.timestamp_millis(), s.end.timestamp_millis()))
                .collect();
            assert_eq!(gaps, expected, "busy: {busy:?}");
        }
    }

    #[test]
    fn inferred_responses_keep_first_match_and_inclusive_tolerance() {
        for (responses, expected) in [
            (vec![(3000, None), (3000, Some(2))], [None, None]),
            (vec![(3000, Some(7))], [Some(7), Some(7)]),
            (
                vec![
                    (-1, Some(9)),
                    (1000, None),
                    (3000, Some(8)),
                    (3000, Some(7)),
                ],
                [None, Some(8)],
            ),
            (vec![(3001, Some(8)), (0, Some(9))], [Some(9), Some(8)]),
            (vec![(-1, Some(1)), (11_001, Some(2))], [None, None]),
        ] {
            let turn = Turn {
                id: String::new(),
                human_shell: false,
                start: time(0),
                end: None,
                items: Vec::new(),
                calls: responses
                    .into_iter()
                    .map(|(ms, item)| Response {
                        seq: 0,
                        time: time(ms),
                        item,
                        call: None,
                    })
                    .collect(),
                prompts: 0..0,
            };
            let mut out = vec![Step {
                kind: StepKind::Tool,
                start: time(2000),
                end: time(3000),
                item: None,
                call: None,
            }];
            inferred_model(&turn, time(10_000), &mut out);
            assert_eq!([out[1].item, out[2].item], expected);
        }
    }
}
