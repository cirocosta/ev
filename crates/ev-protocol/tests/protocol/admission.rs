use ev_protocol::{Event, RemoteLaunch, State, authority::AuthoritativeState, child_id};
use serde_json::{Value, json};
fn event(seq: u64, kind: &str, payload: Value) -> Event {
    let mut value = json!({"seq":seq,"time":"2026-10-23T12:00:00Z","type":kind});
    let key = if kind == "question.async" {
        "async_question".into()
    } else {
        kind.replace('.', "_")
    };
    value[key] = payload;
    serde_json::from_value(value).unwrap()
}
fn apply(state: &mut State, kind: &str, payload: Value) {
    state
        .apply(&event(state.last_seq + 1, kind, payload))
        .unwrap();
}
fn states() -> Vec<State> {
    let mut all = vec![State::default()];
    let mut idle = State::default();
    apply(&mut idle, "session", json!({"id":"s","cwd":"/tmp"}));
    all.push(idle.clone());
    let mut queued = idle.clone();
    apply(
        &mut queued,
        "input",
        json!({"id":"input","text":"task","mode":"queue"}),
    );
    all.push(queued.clone());
    let mut active = queued;
    apply(&mut active, "turn.start", json!({"id":"turn"}));
    all.push(active.clone());
    let mut delivered = active.clone();
    apply(
        &mut delivered,
        "message",
        json!({"role":"user","text":"task","input":"input"}),
    );
    all.push(delivered.clone());
    let mut waiting = delivered.clone();
    apply(
        &mut waiting,
        "approval",
        json!({"id":"approval","tool":"shell","effect":"run command"}),
    );
    apply(
        &mut waiting,
        "question",
        json!({"id":"question","questions":[{"question":"Choose","options":[]}]}),
    );
    all.push(waiting);
    let mut finished = delivered;
    apply(
        &mut finished,
        "turn.end",
        json!({"id":"turn","status":"done"}),
    );
    all.push(finished.clone());
    apply(&mut finished, "close", Value::Null);
    all.push(finished);
    let mut goal = idle.clone();
    apply(
        &mut goal,
        "goal",
        json!({"id":"goal","action":"set","objective":"finish task"}),
    );
    all.push(goal);
    let mut delegated = idle;
    apply(
        &mut delegated,
        "delegation",
        json!({"action":"start","child":child_id("s","call"),"call":"call","task":"inspect","status":"starting"}),
    );
    all.push(delegated);
    all
}

#[test]
fn remote_reservation_proof_requires_a_pending_root_and_ends_at_dispatch() {
    let child = child_id("s", "call");
    let start = json!({"action":"start","child":child,"call":"call","task":"inspect","machine":"far","status":"starting","tree_budget":true,"remote_launch":"pending"});
    let ready = json!({"action":"update","child":child,"status":"starting","remote_reservation_ready":true});
    let claim =
        json!({"action":"update","child":child,"status":"starting","remote_launch":"admitting"});
    let reject = |state: &mut State, change| {
        assert!(
            state
                .apply(&event(state.last_seq + 1, "delegation", change))
                .is_err()
        );
    };

    let mut root = State::default();
    apply(&mut root, "session", json!({"id":"s","cwd":"/tmp"}));
    apply(&mut root, "delegation", start.clone());
    let mut combined = ready.clone();
    combined["remote_launch"] = json!("admitting");
    reject(&mut root, combined);
    apply(&mut root, "delegation", ready.clone());
    assert!(root.delegations()[0].remote_reservation_ready);
    reject(&mut root, ready.clone());

    let mut stopped = root.clone();
    apply(
        &mut stopped,
        "delegation",
        json!({"action":"update","child":child,"status":"interrupted"}),
    );
    reject(
        &mut stopped,
        json!({"action":"update","child":child,"status":"interrupted","remote_launch":"admitting"}),
    );
    assert!(stopped.delegations()[0].remote_reservation_ready);

    apply(&mut root, "delegation", claim);
    assert_eq!(
        root.delegations()[0].remote_launch,
        Some(RemoteLaunch::Admitting)
    );
    assert!(!root.delegations()[0].remote_reservation_ready);
    reject(&mut root, ready.clone());

    let mut nested = State::default();
    apply(
        &mut nested,
        "session",
        json!({"id":"s","cwd":"/tmp","parent":{"session":"b".repeat(32),"call":"nested","machine":"near"}}),
    );
    apply(&mut nested, "delegation", start);
    reject(&mut nested, ready);
}

#[test]
fn a_prompt_needs_a_known_scope_and_its_own_turn() {
    let reject = |state: &mut State, payload: Value| {
        let before = state.clone();
        assert!(
            state
                .apply(&event(state.last_seq + 1, "prompt", payload))
                .is_err()
        );
        assert_eq!(*state, before);
    };
    let mut state = State::default();
    apply(&mut state, "session", json!({"id":"s","cwd":"/tmp"}));
    let prompt = |turn: &str, scope: &str| json!({"turn":turn,"scope":scope,"instructions":"x"});
    let scopes = [
        "system",
        "append",
        "diagram",
        "claude-system",
        "compaction-summary",
    ];
    for scope in scopes {
        reject(&mut state, prompt("turn", scope));
    }
    apply(&mut state, "turn.start", json!({"id":"turn"}));
    for scope in scopes {
        apply(&mut state, "prompt", prompt("turn", scope));
        reject(&mut state, prompt("other", scope));
    }
    for scope in ["", "compaction", "nope"] {
        reject(&mut state, prompt("turn", scope));
    }
    reject(&mut state, Value::Null);
}

#[test]
fn borrowed_admission_matches_fold_and_never_changes_rejected_state() {
    let cases = vec![
        ("session", json!({"id":"new","cwd":"/tmp"})),
        ("input", json!({"id":"input","text":"task","mode":"queue"})),
        (
            "input",
            json!({"id":"other","text":"task","mode":"invalid"}),
        ),
        ("discard", json!({"input":"input"})),
        ("turn.start", json!({"id":"turn"})),
        (
            "prompt",
            json!({"turn":"turn","scope":"system","instructions":"test"}),
        ),
        ("message", json!({"role":"assistant","text":"answer"})),
        (
            "message",
            json!({"role":"user","text":"task","input":"input"}),
        ),
        (
            "message",
            json!({"role":"user","text":"result","delegation":"unknown"}),
        ),
        (
            "approval",
            json!({"id":"approval","tool":"shell","effect":"run"}),
        ),
        ("decision", json!({"approval":"approval","approved":true})),
        ("question", json!({"id":"question","questions":[]})),
        ("answer", json!({"question":"question","answers":[]})),
        ("answer", json!({"question":"question","answers":[{},{}]})),
        ("turn.end", json!({"id":"turn","status":"done"})),
        ("compact", json!({"start":0,"summary":"summary"})),
        ("compact", json!({"start":usize::MAX,"summary":"summary"})),
        ("settings", json!({"provider":"codex"})),
        ("meta", json!({"title":"new title"})),
        ("planning", json!({"enabled":true})),
        (
            "goal",
            json!({"id":"goal","action":"set","objective":"task"}),
        ),
        (
            "goal",
            json!({"id":"goal","action":"pause","reason":"user"}),
        ),
        ("goal", json!({"id":"goal","action":"audit"})),
        ("goal", json!({"id":"goal","action":"unknown"})),
        ("delegation", json!({"action":"pause"})),
        (
            "delegation",
            json!({"action":"start","child":child_id("s","call"),"call":"call","task":"inspect","status":"starting"}),
        ),
        (
            "delegation",
            json!({"action":"update","child":child_id("s","call"),"status":"done","text":"complete"}),
        ),
        ("delegation", json!({"action":"unknown"})),
        (
            "file.edit",
            json!({"client":"client","edit":{"path":"/tmp/file","before_hash":"0000000000000000","after_hash":"1111111111111111"}}),
        ),
        ("close", Value::Null),
        ("future.event", json!({"opaque":"preserved"})),
    ];
    for state in states() {
        for (kind, payload) in &cases {
            for (missing, seq) in [
                (false, state.last_seq + 1),
                (true, state.last_seq + 1),
                (false, 0),
            ] {
                let candidate = event(
                    seq,
                    kind,
                    if missing {
                        Value::Null
                    } else {
                        payload.clone()
                    },
                );
                let before = state.clone();
                let admitted = state.validate_event(&candidate);
                assert_eq!(state, before, "admission mutated state: {kind}");
                let mut folded = state.clone();
                let applied = folded.apply(&candidate);
                assert_eq!(
                    admitted, applied,
                    "admission disagreed with fold: {kind}, seq {seq}, state {}",
                    state.last_seq
                );
                if applied.is_err() {
                    assert_eq!(folded, state, "rejection mutated state: {kind}");
                }
            }
        }
    }
}
fn raw(state: &AuthoritativeState, kind: &str, key: &str, payload: Value) -> Value {
    let mut event = json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z","type":kind});
    event[key] = payload;
    event
}
#[test]
fn prepared_prompt_retains_arbitrary_precision_parameters() {
    let mut state = AuthoritativeState::default();
    let session = raw(
        &state,
        "session",
        "session",
        json!({"id":"a".repeat(32),"cwd":"/tmp","settings":{}}),
    );
    let prepared = state.prepare(&session).unwrap();
    assert_eq!(state.last_seq, 0);
    state.apply_prepared(prepared).unwrap();
    state
        .apply(&raw(
            &state,
            "turn.start",
            "turn_start",
            json!({"id":"numeric"}),
        ))
        .unwrap();
    let schema: Value = serde_json::from_str(
        r#"{"zero":-0,"float_zero":-0.0,"big":1234567890123456789012345678901234567890123456789,"huge":1e400,"tiny":1e-1000}"#,
    )
    .unwrap();
    let prompt = raw(
        &state,
        "prompt",
        "prompt",
        json!({"turn":"numeric","scope":"system","instructions":"policy","tools":[{"parameters":schema}],"future":{"retained":true}}),
    );
    let before = state.clone();
    let prepared = state.prepare(&prompt).unwrap();
    assert_eq!(state, before);
    state.apply_prepared(prepared).unwrap();
    assert_eq!(state.last_seq, before.last_seq + 1);
    let retained = &state.view.prompt.as_ref().unwrap().tools[0].value()["parameters"];
    for key in ["zero", "float_zero", "big", "huge", "tiny"] {
        assert_eq!(retained[key], schema[key]);
    }
}

#[test]
fn prepare_preserves_wrapped_decode_errors_and_strict_validation_precedence() {
    let mut state = AuthoritativeState::default();
    state
        .apply(&raw(
            &state,
            "session",
            "session",
            json!({"id":"a".repeat(32),"cwd":"/tmp"}),
        ))
        .unwrap();
    let malformed = raw(
        &state,
        "message",
        "message",
        json!({"role":"assistant","text":"outside","marks":true}),
    );
    let mut bad_seq = malformed.clone();
    bad_seq["seq"] = json!("bad");
    let mut bad_kind = malformed.clone();
    bad_kind["type"] = json!(true);
    for (record, seq, message) in [
        (
            bad_seq,
            0,
            "invalid event: invalid type: string \"bad\", expected u64",
        ),
        (
            bad_kind,
            2,
            "invalid event: invalid type: boolean `true`, expected a string",
        ),
        (
            malformed,
            2,
            "invalid message marks: invalid type: boolean `true`, expected a sequence",
        ),
    ] {
        let before = state.clone();
        let original = record.clone();
        let error = state.prepare(&record).unwrap_err();
        assert_eq!(error.seq, seq);
        assert_eq!(error.message, message);
        assert_eq!(error.to_string(), format!("event {seq}: {message}"));
        assert_eq!(state, before);
        assert_eq!(record, original);
    }
}

#[test]
fn input_bound_to_a_turn_steers_it_and_nothing_else() {
    let mut active = State::default();
    apply(&mut active, "session", json!({"id":"s","cwd":"/tmp"}));
    apply(&mut active, "turn.start", json!({"id":"turn"}));
    // an input without the field folds as it always did.
    let plain = json!({"id":"plain","text":"go on","mode":"steer"});
    let input: ev_protocol::Input = serde_json::from_value(plain.clone()).unwrap();
    assert_eq!(input.turn, None);
    assert_eq!(serde_json::to_value(&input).unwrap(), plain);
    apply(&mut active, "input", plain);
    let bound = json!({"id":"bound","text":"stop","mode":"steer","turn":"turn"});
    apply(&mut active, "input", bound);
    assert_eq!(active.queue()[1].turn.as_deref(), Some("turn"));
    // it never starts a turn, so it carries no request that needs one.
    for refused in [
        json!({"id":"queued","text":"stop","mode":"queue","turn":"turn"}),
        json!({"id":"empty","text":"stop","mode":"steer","turn":""}),
        json!({"id":"compact","text":"","mode":"steer","turn":"turn","compact":true}),
        json!({"id":"resume","text":"stop","mode":"steer","turn":"turn","resume":"turn"}),
    ] {
        let next = event(active.last_seq + 1, "input", refused.clone());
        assert!(active.clone().apply(&next).is_err(), "{refused}");
    }
}

#[test]
fn input_status_replays_real_journal() {
    use ev_protocol::command::InputState;
    let mut state = State::default();
    let mut authority = AuthoritativeState::default();
    let mut inputs = Vec::new();
    for line in include_str!("../fixtures/multiturn.jsonl").lines() {
        let event: Event = serde_json::from_str(line).unwrap();
        if let Some(input) = &event.input {
            inputs.push(input.id.clone());
        }
        state.apply(&event).unwrap();
        authority
            .apply_text(line, &bytes::Bytes::from(format!("{line}\n")))
            .unwrap();
        for id in &inputs {
            assert_eq!(state.input_status(id), authority.view.input_status(id));
            assert_eq!(
                state.is_last_delivered_input(id),
                authority.view.is_last_delivered_input(id)
            );
        }
    }
    assert!(inputs.iter().any(|id| matches!(
        state.input_status(id),
        Some((_, InputState::Delivered { .. }))
    )));
}

#[test]
fn consumed_status_requires_matching_input_and_reason() {
    use ev_protocol::command::InputState;
    for (input, reason, consumed) in [
        (
            json!({"id":"i","text":"ls","mode":"queue","from":ev_protocol::INPUT_FROM_HUMAN_SHELL}),
            ev_protocol::HUMAN_SHELL_CONSUMED,
            true,
        ),
        (
            json!({"id":"i","text":"","mode":"queue","compact":true}),
            ev_protocol::COMPACT_REQUESTED,
            true,
        ),
        (
            json!({"id":"i","text":"task","mode":"queue"}),
            ev_protocol::HUMAN_SHELL_CONSUMED,
            false,
        ),
        (
            json!({"id":"i","text":"task","mode":"queue"}),
            ev_protocol::COMPACT_REQUESTED,
            false,
        ),
        (
            json!({"id":"i","text":"","mode":"queue","compact":true}),
            "withdrawn",
            false,
        ),
    ] {
        let mut state = states()[1].clone();
        apply(&mut state, "input", input);
        assert_eq!(state.input_status("i"), Some((2, InputState::Queued)));
        apply(&mut state, "discard", json!({"input":"i","reason":reason}));
        let expected = if consumed {
            InputState::Consumed { resolved_seq: 3 }
        } else {
            InputState::Discarded { resolved_seq: 3 }
        };
        assert_eq!(state.input_status("i"), Some((2, expected)));
        assert_eq!(state.input_source("i"), Some(2));
    }
}

#[test]
fn generated_async_reply_status_replays_delivery_and_interruption() {
    use ev_protocol::command::InputState;
    let q = "a".repeat(32);
    let input = "b".repeat(32);
    let op = "c".repeat(32);
    let records = [
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t"})),
        (
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"c","name":"ask_async","arguments":{}}]}),
        ),
        (
            "question.async",
            json!({"kind":"posted","id":q,"turn":"t","call_id":"c","questions":[{"question":"Choose"}]}),
        ),
        (
            "question.async",
            json!({"kind":"operation","question":q,"operation_id":op,"action":{"action":"reply","answers":[{"text":"yes"}]},"input":input}),
        ),
    ];
    let mut state = State::default();
    let mut authority = AuthoritativeState::default();
    for (kind, payload) in records {
        let record = event(state.last_seq + 1, kind, payload);
        let text = serde_json::to_string(&record).unwrap();
        state.apply(&record).unwrap();
        authority
            .apply_text(&text, &bytes::Bytes::from(format!("{text}\n")))
            .unwrap();
    }
    assert_eq!(state.input_status(&input), Some((5, InputState::Queued)));
    assert_eq!(state.queue()[0].mode, ev_protocol::STEER);
    for (kind, payload, expected) in [
        (
            "question.async",
            json!({"kind":"interrupted","input":input,"reason":"restart"}),
            InputState::Discarded { resolved_seq: 6 },
        ),
        (
            "message",
            json!({"role":"user","text":"yes","input":input,"async_answer":{"question":q,"answer":op}}),
            InputState::Delivered {
                resolved_seq: 6,
                turn: Some("t".into()),
            },
        ),
    ] {
        let record = event(6, kind, payload);
        let text = serde_json::to_string(&record).unwrap();
        let mut view = state.clone();
        let mut replay = authority.clone();
        view.apply(&record).unwrap();
        replay
            .apply_text(&text, &bytes::Bytes::from(format!("{text}\n")))
            .unwrap();
        assert_eq!(view.input_status(&input), Some((5, expected)));
        assert_eq!(view.input_status(&input), replay.view.input_status(&input));
    }
}

#[test]
fn every_reply_a_failed_turn_took_is_uncertain() {
    // replies steer, so one turn can take the answers of several cards
    let cards = ["a", "b"].map(|c| c.repeat(32));
    let mut records = vec![
        ("session", json!({"id":"s","cwd":"/tmp"})),
        ("turn.start", json!({"id":"t"})),
        (
            "message",
            json!({"role":"assistant","tool_calls":[
                {"id":"c0","name":"ask_async","arguments":{}},
                {"id":"c1","name":"ask_async","arguments":{}}]}),
        ),
    ];
    for (at, card) in cards.iter().enumerate() {
        records.push((
            "question.async",
            json!({"kind":"posted","id":card,"turn":"t","call_id":format!("c{at}"),
                "questions":[{"question":"Choose"}]}),
        ));
    }
    for (at, card) in cards.iter().enumerate() {
        let (op, input) = (format!("{at}").repeat(32), format!("{}", at + 2).repeat(32));
        records.push((
            "question.async",
            json!({"kind":"operation","question":card,"operation_id":op,"input":input,
                "action":{"action":"reply","answers":[{"text":"yes"}]}}),
        ));
        records.push((
            "message",
            json!({"role":"user","text":"yes","input":input,
                "async_answer":{"question":card,"answer":op}}),
        ));
    }
    records.push((
        "turn.end",
        json!({"id":"t","status":"failed","error":"lost"}),
    ));
    let mut state = State::default();
    let mut transcript = ev_protocol::Transcript::default();
    for (kind, payload) in records {
        let record = event(state.last_seq + 1, kind, payload);
        state.apply(&record).unwrap();
        transcript.push(&record);
    }
    for state in [&state, &transcript.state] {
        for card in &cards {
            assert!(state.async_card(card).unwrap().delivery_uncertain, "{card}");
        }
    }
}

#[test]
fn latest_delivered_input_replays_and_excludes_queued_and_shell_input() {
    let mut state = states()[3].clone();
    apply(
        &mut state,
        "message",
        json!({"role":"user","text":"task","input":"input"}),
    );
    assert!(state.is_last_delivered_input("input"));
    apply(
        &mut state,
        "input",
        json!({"id":"next","text":"next","mode":"queue"}),
    );
    assert!(state.is_last_delivered_input("input"));
    assert!(!state.is_last_delivered_input("next"));
    apply(
        &mut state,
        "message",
        json!({"role":"user","text":"next","input":"next"}),
    );
    assert!(!state.is_last_delivered_input("input"));
    assert!(state.is_last_delivered_input("next"));
    apply(&mut state, "turn.end", json!({"id":"turn","status":"done"}));
    apply(
        &mut state,
        "input",
        json!({"id":"shell","text":"ls","mode":"queue","from":ev_protocol::INPUT_FROM_HUMAN_SHELL}),
    );
    apply(
        &mut state,
        "turn.start",
        json!({"id":"shell-turn","human_shell":true}),
    );
    apply(
        &mut state,
        "discard",
        json!({"input":"shell","reason":ev_protocol::HUMAN_SHELL_CONSUMED}),
    );
    assert!(!state.is_last_delivered_input("next"));
    apply(
        &mut state,
        "turn.end",
        json!({"id":"shell-turn","status":"done"}),
    );
    assert!(!state.is_last_delivered_input("next"));
}
