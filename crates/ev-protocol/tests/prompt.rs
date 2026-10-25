use ev_protocol::{Entry, Event, Prompt, State, Transcript};
use serde_json::{Value, json};

fn event(seq: u64, kind: &str, payload: Value) -> Event {
    let mut value = json!({"seq":seq,"time":"2026-10-18T12:00:00Z","type":kind});
    value[kind.replace('.', "_")] = payload;
    serde_json::from_value(value).unwrap()
}

#[test]
fn prompts_round_trip_and_replay_without_visible_items() {
    let payload = json!({"turn":"t","instructions":"exact\ntext","scope":"system",
        "tools":[{"name":"shell","description":"run","parameters":{"type":"object"}}]});
    let prompt: Prompt = serde_json::from_value(payload.clone()).unwrap();
    assert_eq!(serde_json::to_value(&prompt).unwrap(), payload);
    let log = vec![
        event(1, "session", json!({"id":"s","cwd":"/tmp"})),
        event(2, "turn.start", json!({"id":"t"})),
        event(3, "prompt", payload),
        event(
            4,
            "prompt",
            json!({"turn":"t","instructions":"append text","scope":"append"}),
        ),
        event(5, "turn.end", json!({"id":"t","status":"done"})),
    ];
    let replay = Transcript::from_events(&log);
    let mut owned = Transcript::default();
    for e in log {
        owned.push_owned(Box::new(e));
    }
    assert_eq!(owned.prompts, replay.prompts);
    assert_eq!(owned.entries, replay.entries);
    assert_eq!(replay.prompts.len(), 2);
    assert_eq!(*replay.prompts[0].2, prompt);
    assert_eq!(replay.prompts[1].2.tools, [] as [Value; 0]);
    assert_eq!(replay.state.prompt.as_ref().unwrap().scope, "append");
    assert_eq!(replay.state.messages, 0);
    assert_eq!(
        replay.turns().next().unwrap().items,
        [] as [ev_protocol::Item; 0]
    );
}

#[test]
fn invalid_prompt_is_atomic() {
    let mut state = State::default();
    state
        .apply(&event(1, "session", json!({"id":"s","cwd":"/tmp"})))
        .unwrap();
    let payload = json!({"turn":"t","instructions":"exact","scope":"system"});
    assert!(state.apply(&event(2, "prompt", payload.clone())).is_err());
    assert_eq!(state.last_seq, 1);
    assert!(state.prompt.is_none());
    state
        .apply(&event(2, "turn.start", json!({"id":"t"})))
        .unwrap();
    state.apply(&event(3, "prompt", payload.clone())).unwrap();
    for bad in [
        json!({"turn":"other","instructions":"bad","scope":"system"}),
        json!({"turn":"t","instructions":"bad","scope":"unknown"}),
        Value::Null,
    ] {
        assert!(state.apply(&event(4, "prompt", bad)).is_err());
        assert_eq!(state.last_seq, 3);
        assert_eq!(
            serde_json::to_value(state.prompt.as_deref().unwrap()).unwrap(),
            payload
        );
    }
}

#[test]
fn provenance_is_recorded_and_old_sessions_remain_empty() {
    let source = json!({"path":"/work/AGENTS.md","text":"frozen text"});
    let session = event(
        1,
        "session",
        json!({"id":"s","cwd":"/work",
        "workspace":{"repository":"repo","base_ref":"main","path":"/work","branch":"task"}}),
    );
    let ready = event(
        2,
        "workspace_ready",
        json!({"id":"s","path":"/work","branch":"task","commit":"abc",
        "instructions":"ready instructions","instruction_sources":[source]}),
    );
    let replay = Transcript::from_events(&[session, ready]);
    assert_eq!(replay.instructions().0, "ready instructions");
    assert_eq!(replay.instructions().1[0].text, "frozen text");
    let Entry::Setup(setup) = &replay.entries[0] else {
        panic!("setup")
    };
    assert_eq!(setup.instructions, "ready instructions");
    assert_eq!(setup.instruction_sources[0].path, "/work/AGENTS.md");
    let old = Transcript::from_events(&[event(1, "session", json!({"id":"old","cwd":"/work"}))]);
    assert!(old.state.prompt.is_none());
    assert_eq!(old.prompts.len(), 0);
    assert_eq!(
        old.state.session.instruction_sources,
        [] as [ev_protocol::InstructionSource; 0]
    );
}
