use ev_protocol::{Event, State, Transcript};
use serde_json::{Value, json};

fn event(seq: u64, kind: &str, payload: Value) -> Event {
    let mut value = json!({"seq":seq,"time":"2026-10-18T12:00:00Z","type":kind});
    value[kind] = payload;
    serde_json::from_value(value).unwrap()
}

fn state() -> State {
    let mut state = State::default();
    state
        .apply(&event(1, "session", json!({"id":"abc","cwd":"/work"})))
        .unwrap();
    state
}

#[test]
fn planning_replay_keeps_document_after_exit_without_turn_or_input() {
    let mut state = state();
    for (seq, enabled) in [(2, true), (3, true), (4, false)] {
        state
            .apply(&event(
                seq,
                "planning",
                json!({"enabled":enabled,"client":"viewer"}),
            ))
            .unwrap();
        assert_eq!(state.planning.as_ref().unwrap().enabled, enabled);
        assert_eq!(
            state.planning.as_ref().unwrap().path,
            ".ev.local/plans/abc.md"
        );
        assert!(state.turn.is_none());
        assert_eq!(state.queue(), []);
    }
}

#[test]
fn planning_fold_requires_payload_but_not_command_readiness() {
    let mut state = state();
    let mut missing = event(2, "planning", json!({"enabled":true}));
    missing.planning = None;
    assert!(state.apply(&missing).is_err());
    assert_eq!(state.last_seq, 1);
    state
        .apply(&event(
            2,
            "input",
            json!({"id":"queued","text":"next","mode":"queue"}),
        ))
        .unwrap();
    assert!(state.planning_switch_ready().is_err());
    state
        .apply(&event(3, "planning", json!({"enabled":true})))
        .unwrap();
    assert!(state.planning.as_ref().unwrap().enabled);
    state.turn = Some("running".into());
    state.closed = true;
    state
        .apply(&event(4, "planning", json!({"enabled":false})))
        .unwrap();
    assert!(!state.planning.as_ref().unwrap().enabled);
}

#[test]
fn planning_command_requires_idle_open_session() {
    let mut state = state();
    assert!(state.planning_switch_ready().is_ok());
    state.turn = Some("running".into());
    assert!(state.planning_switch_ready().is_err());
    state.turn = None;
    state.closed = true;
    assert!(state.planning_switch_ready().is_err());
}

#[test]
fn planning_command_waits_for_delegations_even_when_paused() {
    for paused in [false, true] {
        for (status, delivered, ready) in [
            ("running", false, false),
            ("done", false, false),
            ("done", true, true),
        ] {
            let mut state = state();
            state.delegations.push(ev_protocol::DelegationState {
                status: status.into(),
                paused,
                delivered,
                ..Default::default()
            });
            assert_eq!(
                state.planning_switch_ready().is_ok(),
                ready,
                "{status} delivered={delivered} paused={paused}"
            );
            assert_eq!(state.can_stop(), !paused && !ready);
        }
    }
}

#[test]
fn historical_goals_fold_in_planning_while_commands_require_pausing() {
    let mut state = state();
    state
        .apply(&event(2, "planning", json!({"enabled":true})))
        .unwrap();
    state
        .apply(&event(
            3,
            "goal",
            json!({"action":"set","id":"goal","objective":"fix it"}),
        ))
        .unwrap();
    assert!(state.planning_switch_ready().is_err());
    state
        .apply(&event(4, "goal", json!({"action":"pause","id":"goal"})))
        .unwrap();
    assert!(state.planning_switch_ready().is_ok());
    state
        .apply(&event(5, "goal", json!({"action":"resume","id":"goal"})))
        .unwrap();
    assert!(state.planning_switch_ready().is_err());
}

#[test]
fn builtin_planning_context_is_not_displayed_as_a_human_prompt() {
    let mut transcript = Transcript::default();
    transcript.push(&event(1, "session", json!({"id":"abc","cwd":"/work"})));
    let start: Event = serde_json::from_value(json!({"seq":2,"time":"2026-10-18T12:00:00Z","type":"turn.start","turn_start":{"id":"turn"}})).unwrap();
    transcript.push(&start);
    let context = event(
        3,
        "message",
        json!({"role":"user","text":"builtin guidance","planning":true}),
    );
    assert!(context.message.as_ref().unwrap().planning);
    assert_eq!(context.message.as_ref().unwrap().skill, "");
    transcript.push(&context);
    transcript.push(&event(
        4,
        "message",
        json!({"role":"user","text":"my request"}),
    ));
    let ev_protocol::Entry::Turn(turn) = &transcript.entries[0] else {
        panic!("turn")
    };
    assert_eq!(turn.items.len(), 1);
    assert!(matches!(&turn.items[0], ev_protocol::Item::User {text, ..} if text == "my request"));
}
