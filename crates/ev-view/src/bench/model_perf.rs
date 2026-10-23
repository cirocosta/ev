//! Scoped protocol operations; no native UI, layout, fonts, or network work.

use std::hint::black_box;

use ev_protocol::{Event, State, Transcript};
use serde_json::{Value, json};

use super::{Timer, headless};

const ROOT: &str = "11111111111111111111111111111111";
const AT: &str = "2026-10-18T12:00:00Z";

fn event(seq: u64, kind: &str, key: &str, payload: Value) -> Event {
    let mut value = json!({"seq": seq, "time": AT, "type": kind});
    value[key] = payload;
    serde_json::from_value(value).unwrap()
}

fn observation(state: &State, count: usize, exchange: &str) -> Event {
    let milestones: Vec<_> = (0..count)
        .map(|index| {
            json!({"id": format!("{exchange}:{index}"), "seq": state.last_seq,
                "time": AT, "title": "Recorded evidence", "detail": "Evidence detail"})
        })
        .collect();
    event(
        state.last_seq + 1,
        "observation",
        "observation",
        json!({"companion": ev_protocol::companion_id(ROOT), "exchange": exchange,
            "base": state.label.as_ref().map_or(0, |label| label.through),
            "through": state.last_seq,
            "label": {"title": "Generated title", "summary": "Summary", "state": "working"},
            "milestones": milestones}),
    )
}

fn source(state: &mut State) {
    let seq = state.last_seq + 1;
    state
        .apply(&event(
            seq,
            "input",
            "input",
            json!({"id": format!("input-{seq}"), "mode": "queue", "text": "work"}),
        ))
        .unwrap();
}

fn observed(timeline: usize, count: usize) -> (State, Event) {
    let mut state = State::default();
    state
        .apply(&event(
            1,
            "session",
            "session",
            json!({"id": ROOT, "cwd": "/work"}),
        ))
        .unwrap();
    for batch in 0..timeline / 8 {
        source(&mut state);
        let change = observation(&state, 8, &format!("history-{batch}"));
        state.apply(&change).unwrap();
    }
    source(&mut state);
    let change = observation(&state, count, "next");
    (state, change)
}

fn memory_turn(tools: usize, kind: &str, count: usize) -> (Transcript, Event) {
    let calls: Vec<_> = (0..tools)
        .map(|index| json!({"id": format!("call-{index}"), "name": "shell", "arguments": {"command": "true"}}))
        .collect();
    let transcript = Transcript::from_events(&[
        event(1, "session", "session", json!({"id": ROOT, "cwd": "/work"})),
        event(2, "turn.start", "turn_start", json!({"id": "turn"})),
        event(
            3,
            "message",
            "message",
            json!({"role": "assistant", "tool_calls": calls}),
        ),
    ]);
    assert_eq!(transcript.state.last_seq, 3);
    let facts: Vec<_> = (0..count)
        .map(|index| json!({"id": format!("fact-{index}"), "level": "session", "scope": ROOT, "text": "A verified fact"}))
        .collect();
    let payload = match kind {
        "recall" => {
            json!({"role": "user", "text": "[ev memory]\nverified facts", "memory": {"facts": facts}})
        }
        "write" => json!({"role": "tool", "tool_call_id": "call-0", "text": "written memory",
            "facts": {"memory": {"action": "add", "facts": facts}}}),
        _ => json!({"role": "assistant", "text": "An ordinary response"}),
    };
    let change = event(4, "message", "message", payload);
    // setup validation stays outside the measured update.
    let mut checked = transcript.clone();
    checked.push(&change);
    assert_eq!(checked.state.last_seq, 4);
    (transcript, change)
}

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_observations() {
    for (timeline, milestones) in [(0, 0), (0, 1), (0, 8), (128, 0), (128, 1), (128, 8)] {
        let (state, event) = observed(timeline, milestones);
        let name = format!("viewer.model.observation.timeline{timeline}.milestones{milestones}");
        headless::measure(&name, timeline, || {
            let mut states = vec![state.clone(); 8];
            let timer = Timer::start();
            for state in &mut states {
                state.apply(black_box(&event)).unwrap();
                black_box(&state.label);
            }
            (timer.stop(), 8)
        });
    }
}

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_memory() {
    for (tools, kind, facts) in [
        (1, "plain", 0),
        (128, "plain", 0),
        (1, "recall", 1),
        (128, "recall", 8),
        (2048, "recall", 8),
        (128, "write", 8),
    ] {
        let (transcript, event) = memory_turn(tools, kind, facts);
        let name = format!("viewer.model.memory.{kind}.tools{tools}.facts{facts}");
        headless::measure(&name, tools, || {
            let mut work: Vec<_> = (0..4)
                .map(|_| (transcript.clone(), Some(Box::new(event.clone()))))
                .collect();
            let timer = Timer::start();
            for (transcript, event) in &mut work {
                transcript.push_owned(black_box(event.take().unwrap()));
                black_box(&transcript.memory);
            }
            (timer.stop(), 4)
        });
    }
}

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_child_ids() {
    for (name, parent, call) in [
        (
            "viewer.model.child_id.short",
            ROOT.to_string(),
            "call-1".to_string(),
        ),
        (
            "viewer.model.child_id.long",
            "root/界".repeat(200),
            "call/界".repeat(200),
        ),
    ] {
        headless::measure(name, parent.len() + call.len(), || {
            let timer = Timer::start();
            for _ in 0..128 {
                black_box(ev_protocol::child_id(black_box(&parent), black_box(&call)));
            }
            (timer.stop(), 128)
        });
    }
}
