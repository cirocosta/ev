use ev_protocol::{Event, State, Transcript};
use serde_json::{Value, json};

fn event(seq: u64, kind: &str, payload: Value) -> Event {
    let mut value = json!({"seq":seq,"time":"2026-10-18T12:00:00Z","type":kind});
    value[kind.replace('.', "_")] = payload;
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
    assert!(state.planning_enabled());
    assert_eq!(state.planning_pending, Some(false));
}

#[test]
fn planning_activation_follows_the_closed_turn_in_both_transcript_folds() {
    use ev_protocol::{Entry, ModeTransition, Note};

    let events = [
        event(1, "session", json!({"id":"abc","cwd":"/work"})),
        event(2, "turn.start", json!({"id":"running"})),
        event(3, "planning", json!({"enabled":true})),
        event(4, "planning", json!({"enabled":false})),
        event(5, "planning", json!({"enabled":true})),
        event(6, "turn.end", json!({"id":"running","status":"done"})),
    ];
    for owned in [false, true] {
        let mut transcript = Transcript::default();
        for event in &events {
            if owned {
                transcript.push_owned(Box::new(event.clone()));
            } else {
                transcript.push(event);
            }
            assert_eq!(transcript.state.planning_enabled(), event.seq == 6);
        }
        assert_eq!(transcript.state.planning_pending, None);
        assert!(matches!(
            transcript.entries.last(),
            Some(Entry::Note(Note::ModeTransition {
                transition: ModeTransition::PlanEntered,
                ..
            }))
        ));
    }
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
            let child = ev_protocol::child_id("abc", "call");
            let mut apply = |kind, payload| {
                state
                    .apply(&event(state.last_seq + 1, kind, payload))
                    .unwrap();
            };
            apply(
                "delegation",
                json!({"action":"start","call":"call","child":child,
                "task":"test","permissions":"ask","status":"starting"}),
            );
            apply(
                "delegation",
                json!({"action":"update","child":child,"status":status}),
            );
            if delivered {
                apply("turn.start", json!({"id":"t"}));
                apply(
                    "message",
                    json!({"role":"user","delegation":child,
                    "text":format!("Subagent {child} on this machine (done):\n")}),
                );
                apply("turn.end", json!({"id":"t","status":"done"}));
            }
            if paused {
                apply("delegation", json!({"action":"pause"}));
            }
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

#[test]
fn presented_plan_folds_and_implementation_exits_atomically() {
    let mut state = state();
    for (seq, kind, payload) in [
        (2, "planning", json!({"enabled":true})),
        (3, "turn.start", json!({"id":"t"})),
        (
            4,
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"p","name":"present_plan","arguments":{}}]}),
        ),
        (
            5,
            "message",
            json!({"role":"tool","tool_call_id":"p","facts":{"proposal":{"version":"v1"}}}),
        ),
        (6, "turn.end", json!({"id":"t","status":"done"})),
        (
            7,
            "input",
            json!({"id":"implementation","text":"Implement the saved plan.","mode":"steer","implementation":{"version":"v1","content":"# Plan"}}),
        ),
    ] {
        // dotted event names use underscored payload names.
        let mut value = json!({"seq":seq,"time":"2026-10-18T12:00:00Z","type":kind});
        value[kind.replace('.', "_")] = payload;
        state
            .apply(&serde_json::from_value(value).unwrap())
            .unwrap();
    }
    assert!(!state.planning.as_ref().unwrap().enabled);
    assert_eq!(state.queue().len(), 1);
    assert_eq!(
        state.planning.as_ref().unwrap().path,
        ".ev.local/plans/abc.md"
    );
}

fn planning_turn() -> State {
    let mut state = state();
    state
        .apply(&event(2, "planning", json!({"enabled":true})))
        .unwrap();
    state.apply(&serde_json::from_value(json!({"seq":3,"time":"2026-10-18T12:00:00Z","type":"turn.start","turn_start":{"id":"t"}})).unwrap()).unwrap();
    state.apply(&event(4, "message", json!({"role":"assistant","tool_calls":[{"id":"p","name":"present_plan","arguments":{}}]}))).unwrap();
    state
}

#[test]
fn proposal_requires_correlated_success_and_is_invalidated_conservatively() {
    for flag in ["failed", "skipped", "interrupted"] {
        let mut state = planning_turn();
        let mut message =
            json!({"role":"tool","tool_call_id":"p","facts":{"proposal":{"version":"v1"}}});
        message[flag] = json!(true);
        state.apply(&event(5, "message", message)).unwrap();
        assert!(
            state.planning.as_ref().unwrap().proposal.is_none(),
            "{flag}"
        );
    }
    for invalidation in [
        event(5, "input", json!({"id":"new","text":"revise","mode":"steer"})),
        serde_json::from_value(json!({"seq":5,"time":"2026-10-18T12:00:00Z","type":"file.edit","file_edit":{"client":"human","edit":{"path":"/work/.ev.local/plans/abc.md","before_hash":"a".repeat(16),"after_hash":"b".repeat(16)}}})).unwrap(),
    ] {
        let mut state = planning_turn();
        state.apply(&invalidation).unwrap();
        state.apply(&event(6,"message",json!({"role":"tool","tool_call_id":"p","facts":{"proposal":{"version":"late"}}}))).unwrap();
        assert!(state.planning.as_ref().unwrap().proposal.is_none());
    }
    let mut state = planning_turn();
    state.apply(&event(5, "message", json!({"role":"assistant","tool_calls":[{"id":"p","name":"present_plan","arguments":{}},{"id":"q","name":"present_plan","arguments":{}}]}))).unwrap();
    state
        .apply(&event(
            6,
            "message",
            json!({"role":"tool","tool_call_id":"p","facts":{"proposal":{"version":"first"}}}),
        ))
        .unwrap();
    state
        .apply(&event(
            7,
            "message",
            json!({"role":"tool","tool_call_id":"p","facts":{"proposal":{"version":"duplicate"}}}),
        ))
        .unwrap();
    assert_eq!(
        state
            .planning
            .as_ref()
            .unwrap()
            .proposal
            .as_ref()
            .unwrap()
            .version,
        "first"
    );
    state
        .apply(&event(
            8,
            "message",
            json!({"role":"tool","tool_call_id":"q","facts":{"proposal":{"version":"other"}}}),
        ))
        .unwrap();
    assert_eq!(
        state
            .planning
            .as_ref()
            .unwrap()
            .proposal
            .as_ref()
            .unwrap()
            .version,
        "other"
    );

    let mut state = planning_turn();
    state
        .apply(&event(
            5,
            "message",
            json!({"role":"tool","tool_call_id":"foreign","facts":{"proposal":{"version":"v1"}}}),
        ))
        .unwrap();
    assert!(state.planning.as_ref().unwrap().proposal.is_none());
    state
        .apply(&event(
            6,
            "message",
            json!({"role":"tool","tool_call_id":"p","facts":{"proposal":{"version":"v1"}}}),
        ))
        .unwrap();
    assert_eq!(
        state
            .planning
            .as_ref()
            .unwrap()
            .proposal
            .as_ref()
            .unwrap()
            .version,
        "v1"
    );
    state.apply(&serde_json::from_value(json!({"seq":7,"time":"2026-10-18T12:00:00Z","type":"turn.end","turn_end":{"id":"t","status":"interrupted"}})).unwrap()).unwrap();
    assert!(state.planning.as_ref().unwrap().proposal.is_none());
}

#[test]
fn accepted_plan_survives_goal_edits_and_replay_but_not_replacement() {
    let prefix = [
        event(1, "session", json!({"id":"abc","cwd":"/work"})),
        event(2, "planning", json!({"enabled":true})),
        event(
            3,
            "input",
            json!({"id":"accepted","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"goal":true,"version":"v1","content":"# Original\n\nAccepted scope"}}),
        ),
        event(
            4,
            "goal",
            json!({"id":"accepted","action":"edit","objective":"# Revised scope"}),
        ),
    ];
    let mut borrowed = Transcript::default();
    let mut owned = Transcript::default();
    for e in &prefix {
        borrowed.push(e);
        owned.push_owned(Box::new(e.clone()));
    }
    assert_eq!(borrowed, owned);
    assert_eq!(
        borrowed.state.goal.as_ref().unwrap().objective,
        "# Revised scope"
    );
    let accepted = borrowed.accepted_plan().unwrap();
    assert_eq!(accepted.version, "v1");
    assert_eq!(accepted.content, "# Original\n\nAccepted scope");
    let mut same_id = borrowed.clone();
    same_id.push(&event(
        5,
        "goal",
        json!({"id":"accepted","action":"set","objective":"Replacement with reused id"}),
    ));
    assert!(same_id.accepted_plan().is_none());
    borrowed.push(&event(5, "goal", json!({"id":"accepted","action":"clear"})));
    assert!(borrowed.accepted_plan().is_none());
    owned.push(&event(
        5,
        "goal",
        json!({"id":"different","action":"set","objective":"Plain goal"}),
    ));
    assert!(owned.accepted_plan().is_none());
    assert_eq!(owned.state.goal.as_ref().unwrap().objective, "Plain goal");
}

#[test]
fn historical_non_goal_implementation_has_no_accepted_goal_document() {
    let mut transcript = Transcript::default();
    for e in [
        event(1, "session", json!({"id":"abc","cwd":"/work"})),
        event(2, "planning", json!({"enabled":true})),
        event(
            3,
            "input",
            json!({"id":"accepted","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"version":"v1","content":"# Legacy handoff"}}),
        ),
    ] {
        transcript.push(&e);
    }
    assert!(transcript.accepted_plan().is_none());
}

#[test]
fn implementation_shape_is_strict_and_envelope_is_bounded() {
    for bad in [
        json!({"version":"v","content":"p","path":"x"}),
        json!({"version":"v"}),
        json!(["v", "p"]),
        json!(["v", "p", true]),
        json!({"version":"v","content":"p","goal":"yes"}),
        json!({"version":"v","content":"p","goal":null}),
        json!({"version":"v","content":"p","goal":true,"other":true}),
        json!("x"),
    ] {
        assert!(
            serde_json::from_value::<ev_protocol::Input>(json!({"implementation":bad})).is_err()
        );
    }
    // derived struct deserialization also accepts arrays; these wire values must be objects.
    assert!(serde_json::from_value::<ev_protocol::PlanProposal>(json!(["v"])).is_err());
    let mut input = ev_protocol::Input {
        id: "i".into(),
        text: ev_protocol::IMPLEMENT_PLAN_TEXT.into(),
        mode: "steer".into(),
        implementation: Some(ev_protocol::PlanImplementation {
            goal: false,
            version: "v".into(),
            content: "\u{1}".repeat(ev_protocol::MAX_PLAN_BYTES),
        }),
        ..Default::default()
    };
    assert!(input.check_implementation().is_ok());
    assert!(serde_json::to_vec(&input).unwrap().len() < 2 * 1024 * 1024);
    assert!(
        serde_json::to_value(&input).unwrap()["implementation"]
            .get("goal")
            .is_none()
    );
    input.implementation.as_mut().unwrap().goal = true;
    assert!(input.check_implementation().unwrap_err().contains("16 KiB"));
    input.implementation.as_mut().unwrap().content = "x".repeat(16 * 1024);
    assert!(input.check_implementation().is_ok());
    input.implementation.as_mut().unwrap().content.push('x');
    assert!(input.check_implementation().is_err());
    input.implementation.as_mut().unwrap().goal = false;
    assert!(input.check_implementation().is_ok());
    input.implementation.as_mut().unwrap().content = "x".repeat(ev_protocol::MAX_PLAN_BYTES + 1);
    assert!(input.check_implementation().is_err());
    input.text.clear();
    assert!(input.check_implementation().is_err());
}

#[test]
fn a_compaction_request_keeps_the_presented_plan() {
    let mut state = planning_turn();
    state
        .apply(&event(
            5,
            "message",
            json!({"role":"tool","tool_call_id":"p","facts":{"proposal":{"version":"v1"}}}),
        ))
        .unwrap();
    state.apply(&serde_json::from_value(json!({"seq":6,"time":"2026-10-18T12:00:00Z","type":"turn.end","turn_end":{"id":"t","status":"done"}})).unwrap()).unwrap();
    state
        .apply(&event(
            7,
            "input",
            json!({"id":"compact","mode":"queue","compact":true}),
        ))
        .unwrap();
    let proposal = |state: &State| state.planning.as_ref().unwrap().proposal.clone();
    assert_eq!(proposal(&state).unwrap().version, "v1");
    state
        .apply(&event(
            8,
            "input",
            json!({"id":"other","text":"revise","mode":"queue"}),
        ))
        .unwrap();
    assert!(proposal(&state).is_none());
}
