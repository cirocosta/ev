//! Wall-clock authoritative replay, as when a server opens a session.
//! `cargo bench -p ev-protocol --bench message_fold`; compare saved binaries of
//! two revisions alternately under `taskset -c 2`.
//!
//! Replayed states stay alive until timing ends. Dropping each state before the
//! next replay lets the allocator trim and refault the heap, which measures the
//! allocator rather than the fold.
use ev_protocol::authority::AuthoritativeState;
use serde_json::{Value, json};
use std::{hint::black_box, time::Instant};

/// A coding session: per turn a request, three shell calls with provider
/// replay and output, and an answer.
fn session(turns: usize) -> Vec<Value> {
    let mut events = Vec::new();
    let mut push = |kind: &str, key: &str, payload: Value| {
        let mut event = json!({"seq":events.len() + 1,"time":"2026-10-23T12:00:00Z","type":kind});
        event[key] = payload;
        events.push(event);
    };
    push("session", "session", json!({"id":"fixture","cwd":"/tmp"}));
    for turn in 0..turns {
        push("turn.start", "turn_start", json!({"id":format!("t{turn}")}));
        push(
            "message",
            "message",
            json!({"role":"user","text":"fix the failing test and explain"}),
        );
        for call in 0..3 {
            let id = format!("c{turn}-{call}");
            let items: Vec<Value> = (0..8)
                .map(|i| json!({"type":"reasoning","id":i,"encrypted_content":"x".repeat(600)}))
                .collect();
            push(
                "message",
                "message",
                json!({"role":"assistant","replay":{"provider":"codex-output","model":"m","items":items},
                    "tool_calls":[{"id":id,"name":"shell","arguments":{"action":"run","command":"cargo test"}}]}),
            );
            push(
                "message",
                "message",
                json!({"role":"tool","tool_call_id":id,"text":"test output line\n".repeat(200)}),
            );
        }
        push(
            "message",
            "message",
            json!({"role":"assistant","text":"Done; all tests pass."}),
        );
        push(
            "turn.end",
            "turn_end",
            json!({"id":format!("t{turn}"),"status":"done"}),
        );
    }
    events
}

/// Messages that each carry 128 opaque provider replay items.
fn provider_replay() -> Vec<Value> {
    let message = json!({"role":"assistant","text":"The targeted checks passed.",
        "replay":{"provider":"fixture","model":"fixture","items":(0..128).map(|index|
            json!({"type":"reasoning","id":index,"content":"opaque provider evidence ".repeat(32)}))
            .collect::<Vec<_>>()}});
    let mut events = vec![
        json!({"seq":1,"time":"2026-10-23T12:00:00Z","type":"session",
            "session":{"id":"fixture","cwd":"/tmp"}}),
        json!({"seq":2,"time":"2026-10-23T12:00:00Z","type":"turn.start",
            "turn_start":{"id":"turn"}}),
    ];
    for seq in 3..67 {
        events.push(
            json!({"seq":seq,"time":"2026-10-23T12:00:00Z","type":"message","message":message}),
        );
    }
    events
}

fn replay(events: &[Value]) -> AuthoritativeState {
    let mut state = AuthoritativeState::default();
    for event in events {
        state.apply(black_box(event)).unwrap();
    }
    state
}

fn main() {
    let iterations = std::env::var("EV_MESSAGE_FOLD_ITERATIONS")
        .map_or(20, |value| value.parse::<usize>().expect("iteration count"));
    for (case, events) in [
        ("session_400_turns", session(400)),
        ("provider_replay", provider_replay()),
    ] {
        let mut retained = Vec::with_capacity(iterations);
        let mut took = Vec::with_capacity(iterations);
        for _ in 0..iterations {
            let start = Instant::now();
            retained.push(replay(black_box(&events)));
            took.push(start.elapsed());
        }
        took.sort();
        println!(
            "{}",
            json!({"case":case,"events":events.len(),"iterations":iterations,
                "median_ns":took[iterations / 2].as_nanos(),"min_ns":took[0].as_nanos()})
        );
        drop(black_box(retained));
    }
}
