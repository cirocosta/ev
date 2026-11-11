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
    assert!(replay.prompts[1].2.tools.is_empty());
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

#[test]
fn equal_prompts_share_their_instructions_and_tools_while_one_holds_them() {
    let prompt = |turn: &str, instructions: &str, tool: &str| -> Prompt {
        serde_json::from_value(
            json!({"turn":turn,"instructions":instructions,"scope":"system",
            "tools":[{"name":tool,"parameters":{"type":"object"}}]}),
        )
        .unwrap()
    };
    let first = prompt("a", "shared instructions", "shell").shared();
    let second = prompt("b", "shared instructions", "shell").shared();
    assert!(std::sync::Arc::ptr_eq(
        &first.instructions,
        &second.instructions
    ));
    assert!(std::sync::Arc::ptr_eq(&first.tools, &second.tools));
    assert_eq!(
        (second.turn.as_str(), second.scope.as_str()),
        ("b", "system")
    );
    // another text or tool list is its own copy.
    let other = prompt("c", "other instructions", "read_file").shared();
    assert!(!std::sync::Arc::ptr_eq(
        &first.instructions,
        &other.instructions
    ));
    assert!(!std::sync::Arc::ptr_eq(&first.tools, &other.tools));
    assert_eq!(&*other.instructions, "other instructions");
    // nothing keeps a copy once its prompts are gone.
    let held = std::sync::Arc::downgrade(&first.instructions);
    drop((first, second));
    assert!(held.upgrade().is_none());
}

#[test]
fn a_delivered_input_names_its_author_to_the_model_and_apart_to_readers() {
    let author: ev_protocol::Author = serde_json::from_value(json!({"name":"Alice"})).unwrap();
    // the model reads the name in front; a reader gets the two apart.
    for (written, read) in [
        ("fix it", "[Alice] fix it"),
        ("", "[Alice]"),
        ("[Alice] x", "[Alice] [Alice] x"),
    ] {
        assert_eq!(author.says(written), read);
        assert_eq!(author.said(read), written);
    }
    let bob = json!({"name":"Bob"});
    let mut log = vec![
        event(1, "session", json!({"id":"s","cwd":"/tmp"})),
        event(
            2,
            "input",
            json!({"id":"i","text":"fix it","mode":"queue","author":author}),
        ),
        event(3, "turn.start", json!({"id":"t"})),
        // delivered while the session had one author: no name in the text.
        event(
            4,
            "message",
            json!({"role":"user","input":"i","text":"fix it"}),
        ),
    ];
    let said = |log: &[Event]| {
        let replay = Transcript::from_events(log);
        let said: Vec<_> = replay
            .turns()
            .flat_map(|turn| &turn.items)
            .filter_map(|item| match item {
                ev_protocol::Item::User { text, author, .. } => Some((
                    text.clone(),
                    author.as_ref().map(|author| author.name.clone()),
                )),
                _ => None,
            })
            .collect();
        (replay.state.authors().len(), said)
    };
    // the name is the input's, though the session has one author for now.
    assert_eq!(
        said(&log),
        (1, vec![("fix it".into(), Some("Alice".into()))])
    );
    log.extend([
        event(
            5,
            "input",
            json!({"id":"j","text":"and this","mode":"steer","author":bob}),
        ),
        event(
            6,
            "message",
            json!({"role":"user","input":"j","text":"[Bob] and this","author":bob}),
        ),
        event(
            7,
            "input",
            json!({"id":"k","text":"and no name","mode":"steer"}),
        ),
        event(
            8,
            "message",
            json!({"role":"user","input":"k","text":"and no name"}),
        ),
    ]);
    // a replay names the earlier, unprefixed message too.
    assert_eq!(
        said(&log),
        (
            2,
            vec![
                ("fix it".into(), Some("Alice".into())),
                ("and this".into(), Some("Bob".into())),
                ("and no name".into(), None),
            ]
        )
    );
}
