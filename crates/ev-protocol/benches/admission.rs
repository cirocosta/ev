//! Append admission only: durability and model work are deliberately outside the
//! timed section. Run the same executable before/after on the same host/profile.
use ev_protocol::authority::AuthoritativeState;
use serde_json::{Value, json};
use std::{hint::black_box, time::Instant};

fn event(state: &AuthoritativeState, kind: &str, key: &str, payload: Value) -> Value {
    let mut value = json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z","type":kind});
    value[key] = payload;
    value
}
fn apply(state: &mut AuthoritativeState, kind: &str, key: &str, payload: Value) {
    let value = event(state, kind, key, payload);
    state.apply(&value).unwrap();
}
fn history(turns: usize) -> AuthoritativeState {
    let mut state = AuthoritativeState::default();
    apply(
        &mut state,
        "session",
        "session",
        json!({"id":"a".repeat(32),"cwd":"/tmp","settings":{"permissions":"ask","provider":"codex","model":"fixture"}}),
    );
    for index in 0..turns {
        let id = format!("{index:032x}");
        apply(
            &mut state,
            "input",
            "input",
            json!({"id":id,"text":"Inspect the workspace and report verified results.","mode":"queue"}),
        );
        apply(&mut state, "turn.start", "turn_start", json!({"id":id}));
        apply(
            &mut state,
            "message",
            "message",
            json!({"role":"user","input":id,"text":"Inspect the workspace and report verified results."}),
        );
        apply(
            &mut state,
            "message",
            "message",
            json!({"role":"assistant","text":"The targeted tests passed. The workspace contains the requested implementation."}),
        );
        apply(
            &mut state,
            "turn.end",
            "turn_end",
            json!({"id":id,"status":"done"}),
        );
    }
    apply(
        &mut state,
        "turn.start",
        "turn_start",
        json!({"id":"active"}),
    );
    state
}
fn main() {
    let iterations = std::env::var("EV_ADMISSION_ITERATIONS")
        .ok()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(500);
    let rounds = 5;
    for turns in [1, 100, 1_000, 10_000] {
        let state = history(turns);
        for (kind, key, payload) in [
            (
                "message",
                "message",
                json!({"role":"assistant","text":"Verified the targeted checks."}),
            ),
            (
                "meta",
                "meta",
                json!({"title":"Admission benchmark","client":"fixture"}),
            ),
        ] {
            let value = event(&state, kind, key, payload);
            for _ in 0..20 {
                state.validate_event(black_box(&value)).unwrap();
            }
            for round in 0..rounds {
                let start = Instant::now();
                for _ in 0..iterations {
                    black_box(&state).validate_event(black_box(&value)).unwrap();
                }
                println!(
                    "{}",
                    json!({"case":kind,"turns":turns,"events":state.last_seq,"round":round,"iterations":iterations,"elapsed_ns":start.elapsed().as_nanos()})
                );
            }
        }
    }
}
