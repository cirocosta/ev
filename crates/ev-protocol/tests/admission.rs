use ev_protocol::{Event, State, authority::AuthoritativeState, child_id};
use serde_json::{Value, json};
fn event(seq: u64, kind: &str, payload: Value) -> Event {
    let mut value = json!({"seq":seq,"time":"2026-10-23T12:00:00Z","type":kind});
    value[kind.replace('.', "_")] = payload;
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
        json!({"action":"start","child":child_id("s","call"),"call":"call","task":"inspect","permissions":"ask","status":"starting"}),
    );
    all.push(delegated);
    let mut aside = State::default();
    apply(
        &mut aside,
        "session",
        json!({"id":"aside","cwd":"","fork":{"session":"s","seq":1},"aside":{"policy":"reference only","request_hash":"fixed"}}),
    );
    all.push(aside.clone());
    apply(&mut aside, "aside.close", Value::Null);
    all.push(aside);
    all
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
            json!({"action":"start","child":child_id("s","call"),"call":"call","task":"inspect","permissions":"ask","status":"starting"}),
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
        ("aside.close", Value::Null),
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
fn prepared_transition_borrows_record_and_rejects_stale_commit() {
    let mut state = AuthoritativeState::default();
    let session = raw(
        &state,
        "session",
        "session",
        json!({"id":"a".repeat(32),"cwd":"/tmp","settings":{"permissions":"ask"}}),
    );
    let prepared = state.prepare(&session).unwrap();
    assert_eq!(state.last_seq, 0);
    state.apply_prepared(prepared).unwrap();
    let intended = raw(&state, "meta", "meta", json!({"title":"intended"}));
    let intervening = raw(&state, "meta", "meta", json!({"title":"another change"}));
    let prepared = state.prepare(&intended).unwrap();
    state.apply(&intervening).unwrap();
    let before = state.clone();
    assert!(state.apply_prepared(prepared).is_err());
    assert_eq!(state, before);
    let future = raw(&state, "future.kind", "opaque", json!({"version":2}));
    let prepared = state.prepare(&future).unwrap();
    state.apply_prepared(prepared).unwrap();
    assert_eq!(future["opaque"]["version"], 2);
}
