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
    /// An event ended this interval, even if the turn is still running.
    pub finished: bool,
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

/// Drop rounding noise, but keep explicit tools and decisions for navigation.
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
                && approval.delegation.is_empty()
            {
                approvals
                    .entry(approval.call_id.as_str())
                    .or_insert((index, *time, *decided));
            }
        }
        let mut steps = Vec::new();
        for (index, item) in self.items.iter().enumerate() {
            match item {
                Item::Tool(tool) => {
                    let previous = previous_call(self, index);
                    let approval = approvals.get(tool.call.id.as_str()).copied();
                    if previous.is_some_and(|p| p.result.is_none())
                        && approval.is_none()
                        && tool.result.is_none()
                    {
                        // a queued call has no run to extend to the live edge.
                        continue;
                    }
                    let after = previous.and_then(|p| p.result.as_ref().map(|r| r.time));
                    tool_steps(tool, index, end, after, approval, &mut steps);
                }
                Item::Note(Note::Compact {
                    call: Some(call), ..
                }) => steps.push(Step {
                    kind: StepKind::Compact,
                    start: call.start,
                    end: call.end(),
                    finished: true,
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
        steps.retain(|s| s.ms() >= MIN_MS || matches!(s.kind, StepKind::Tool | StepKind::Approval));
        steps.sort_by_key(|s| (s.start, s.kind));
        steps
    }
}

/// only sequential calls in the same model message wait for their
/// predecessor. subagents and nested code-mode calls can overlap.
fn previous_call(turn: &Turn, index: usize) -> Option<&ToolCallItem> {
    let (Some(Item::Tool(tool)), Some(Item::Tool(before))) =
        (turn.items.get(index), turn.items.get(index.checked_sub(1)?))
    else {
        return None;
    };
    (tool.child.is_none() && tool.message_seq != 0 && before.message_seq == tool.message_seq)
        .then_some(before)
}

fn tool_steps(
    tool: &ToolCallItem,
    index: usize,
    end: Time,
    after: Option<Time>,
    approval: Option<(usize, Time, Option<Time>)>,
    out: &mut Vec<Step>,
) {
    let mut push = |kind, start, end, item, finished| {
        out.push(Step {
            kind,
            start,
            end,
            item: Some(item),
            call: None,
            finished,
        });
    };
    // a measured run starts after approval. older logs only distinguish
    // the time of the request and the time of the result.
    let run = tool.result.as_ref().and_then(|r| r.run);
    let (kind, mut start, finish) = if let Some(run) = run {
        (StepKind::Queued, tool.time, run.start)
    } else {
        let finished = tool.result.as_ref().map_or(end, |r| r.time).min(end);
        let asked = after.map_or(tool.time, |a| a.max(tool.time));
        (StepKind::Tool, asked.min(finished), finished)
    };
    // split the queue or inferred run at the actual wait. a later request
    // must not give the time before it back to the model.
    if let Some((at, requested, decided)) = approval {
        let from = requested.max(start);
        let to = decided.unwrap_or(finish).min(finish);
        if from <= to {
            if start < from {
                push(kind, start, from, index, true);
            }
            push(
                StepKind::Approval,
                from,
                to,
                at,
                decided.is_some() || tool.result.is_some(),
            );
            if decided.is_none() && tool.result.is_none() {
                return;
            }
            start = to;
        }
    }
    if start < finish || run.is_none() {
        push(kind, start, finish, index, tool.result.is_some());
    }
    if let Some(run) = run {
        push(StepKind::Tool, run.start, run.end(), index, true);
    }
}

fn measured_model(turn: &Turn, out: &mut Vec<Step>) {
    for response in &turn.calls {
        let Some(call) = response.call else { continue };
        out.push(Step {
            kind: StepKind::Model,
            start: call.start,
            end: call.end(),
            finished: true,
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
            finished: response.is_some(),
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
    fn review_regression_relayed_approval_does_not_change_tool_steps() {
        let approval = |start, decided| Item::Approval {
            time: time(start),
            approval: crate::Approval {
                call_id: "tool".into(),
                delegation: "child".into(),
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
                    human_shell: false,
                    child: None,
                }),
                approval(2000, 12_000),
                approval(1000, 3000),
            ],
            calls: vec![],
            prompts: 0..0,
        };
        let mut without_history = turn.clone();
        without_history.items.truncate(1);
        assert_eq!(
            turn.steps(time(10_000)),
            without_history.steps(time(10_000))
        );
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
                    finished: true,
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
                finished: true,
                item: None,
                call: None,
            }];
            inferred_model(&turn, time(10_000), &mut out);
            assert_eq!([out[1].item, out[2].item], expected);
        }
    }
}
