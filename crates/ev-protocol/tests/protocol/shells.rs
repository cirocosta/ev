use ev_protocol::{Event, Transcript};
use serde_json::{Value, json};

fn push(log: &mut Vec<Event>, kind: &str, payload: Value) {
    let mut value = json!({"seq":log.len()+1,"time":"2026-01-01T00:00:00Z","type":kind});
    value[kind.replace('.', "_")] = payload;
    log.push(serde_json::from_value(value).unwrap());
}
fn start() -> Vec<Event> {
    let mut log = Vec::new();
    push(&mut log, "session", json!({"id":"s","cwd":"/tmp"}));
    push(&mut log, "turn.start", json!({"id":"t"}));
    log
}
fn call(log: &mut Vec<Event>, id: &str, name: &str, args: Value) {
    let mut message = json!({"role":"assistant","tool_calls":[{"id":id,"name":name}]});
    message["tool_calls"][0]["arguments"] = args;
    push(log, "message", message);
}
fn result(log: &mut Vec<Event>, id: &str, observation: &Value) {
    push(
        log,
        "message",
        json!({"role":"tool","tool_call_id":id,"text":observation.to_string()}),
    );
}
fn obs(id: &str, output: &str, running: bool) -> Value {
    json!({"id":id,"output":output,"running":running,"exit_code":if running {Value::Null} else {json!(0)}})
}
fn replay(log: &[Event]) -> Transcript {
    let borrowed = Transcript::from_events(log);
    let mut owned = Transcript::default();
    for event in log {
        owned.push_owned(Box::new(event.clone()));
    }
    assert_eq!(owned.shells, borrowed.shells);
    assert_eq!(owned.entries, borrowed.entries);
    borrowed
}

#[test]
fn incremental_cross_turn_chunks_empty_poll_stop_and_late_bytes() {
    let mut log = start();
    call(
        &mut log,
        "run",
        "shell",
        json!({"action":"run","command":"printf hello"}),
    );
    let pending = replay(&log);
    assert_eq!(pending.shells.process((0, 0)).unwrap().observations, []);
    result(&mut log, "run", &obs("p", "hel", true));
    call(
        &mut log,
        "empty",
        "shell",
        json!({"action":"poll","id":"p"}),
    );
    result(&mut log, "empty", &obs("p", "", true));
    push(&mut log, "turn.end", json!({"id":"t","status":"done"}));
    push(&mut log, "turn.start", json!({"id":"next"}));
    for (id, action, text, running) in [
        ("partial", "poll", "lo", true),
        ("stop", "stop", "!", false),
        ("late", "poll", "\n", false),
    ] {
        call(&mut log, id, "shell", json!({"action":action,"id":"p"}));
        result(&mut log, id, &obs("p", text, running));
    }
    let mut transcript = replay(&log);
    let process = transcript.shells.process((1, 2)).unwrap();
    assert_eq!(process.origin, (0, 0));
    assert_eq!(
        process
            .observations
            .iter()
            .map(|o| o.output.as_deref().unwrap())
            .collect::<Vec<_>>(),
        ["hel", "", "lo", "!", "\n"]
    );
    assert_eq!(process.observations[3].exit_code, Some(0));
    assert_eq!(transcript.shells.last_changed_entry(), Some(0));
    let shells = transcript.shells.clone();
    transcript.push(log.last().unwrap());
    assert_eq!(shells, transcript.shells, "duplicate must not mutate index");
}

#[test]
fn wait_indexes_each_observation_without_aliasing_the_aggregate_call() {
    let mut log = start();
    for id in ["a", "b"] {
        call(&mut log, id, "shell", json!({"command":id}));
        result(&mut log, id, &obs(id, "", true));
    }
    call(
        &mut log,
        "wait",
        "shell",
        json!({"action":"wait","ids":["a","b"]}),
    );
    result(
        &mut log,
        "wait",
        &json!({"complete":false,"results":[
            {"id":"a","running":false,"exit_code":7,"output":"a bytes","output_end":"eof"},
            {"id":"b","running":true,"exit_code":null,"output":"b bytes","output_end":"pending"}
        ]}),
    );
    let mut transcript = replay(&log);
    assert!(transcript.shells.process((0, 2)).is_none());
    for (at, expected, exit_code) in [(0, "a bytes", Some(7)), (1, "b bytes", None)] {
        let process = transcript.shells.process((0, at)).unwrap();
        assert_eq!(process.observations.len(), 2);
        let last = &process.observations[1];
        assert_eq!(last.output.as_deref(), Some(expected));
        assert_eq!(last.exit_code, exit_code);
        assert_eq!(last.running, Some(exit_code.is_none()));
    }
    transcript
        .shells
        .release_output((0, 2), log.last().unwrap().seq);
    for at in [0, 1] {
        assert!(
            transcript.shells.process((0, at)).unwrap().observations[1]
                .output
                .is_none()
        );
    }
}

#[test]
fn shell_wait_replays_a_warning_only_on_a_confirmed_zero_exit() {
    let mut log = start();
    for id in ["a", "b"] {
        call(&mut log, id, "shell", json!({"command":id}));
        result(&mut log, id, &obs(id, "", true));
    }
    call(
        &mut log,
        "join",
        "shell",
        json!({"action":"wait","ids":["a","b"]}),
    );
    result(
        &mut log,
        "join",
        &json!({"results":[
            {"id":"a","running":false,"exit_code":0,"warning":"check output","output":""},
            {"id":"b","running":false,"exit_code":7,"warning":"unexpected","output":""}
        ]}),
    );
    let t = replay(&log);
    assert_eq!(t.shells.origins((0, 2)), &[(0, 0), (0, 1)]);
    for i in 0..2 {
        let row = &t.shells.process((0, i)).unwrap().observations[1];
        assert_eq!(row.output_warning, i == 0);
    }
}

#[test]
fn result_sequence_not_call_order_and_experiment_origin() {
    let mut log = start();
    call(&mut log, "a", "experiment", json!({"command":"a"}));
    call(
        &mut log,
        "b",
        "shell",
        json!({"action":"run","command":"b"}),
    );
    result(&mut log, "b", &obs("b", "B", true));
    result(&mut log, "a", &obs("a", "A", true));
    call(
        &mut log,
        "first",
        "shell",
        json!({"action":"poll","id":"a"}),
    );
    call(
        &mut log,
        "second",
        "shell",
        json!({"action":"poll","id":"a"}),
    );
    result(&mut log, "second", &obs("a", "2", true));
    result(&mut log, "first", &obs("a", "1", true));
    let t = replay(&log);
    let a = t.shells.process((0, 0)).unwrap();
    assert_eq!(a.origin, (0, 0));
    assert_eq!(
        a.observations.iter().map(|o| o.seq).collect::<Vec<_>>(),
        [6, 9, 10]
    );
    assert_eq!(a.observations[1].output.as_deref(), Some("2"));
    assert_eq!(t.shells.process((0, 1)).unwrap().observations.len(), 1);
}

#[test]
fn orphan_mismatch_and_unsuccessful_controls_stay_ordinary() {
    let mut log = start();
    call(
        &mut log,
        "run",
        "shell",
        json!({"action":"run","command":"x"}),
    );
    result(&mut log, "run", &obs("p", "x", true));
    for (n, extra, id) in [
        ("orphan", json!({}), "unknown"),
        ("wrong", json!({}), "p"),
        ("failed", json!({"failed":true}), "p"),
        ("skipped", json!({"skipped":true}), "p"),
        ("interrupted", json!({"interrupted":true}), "p"),
        (
            "facts-mismatch",
            json!({"facts":{"shell":{"id":"other"}}}),
            "p",
        ),
    ] {
        call(&mut log, n, "shell", json!({"action":"poll","id":id}));
        let text = if n == "wrong" {
            obs("other", "wrong", false).to_string()
        } else if n == "facts-mismatch" {
            obs("p", "wrong", false).to_string()
        } else {
            "error".into()
        };
        let mut m = json!({"role":"tool","tool_call_id":n,"text":text});
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        push(&mut log, "message", m);
    }
    let t = replay(&log);
    for item in 1..=6 {
        assert!(t.shells.process((0, item)).is_none());
    }
    assert_eq!(t.shells.process((0, 0)).unwrap().observations.len(), 1);
}

#[test]
fn capped_json_facts_and_truncation_gaps_are_not_output_fragments() {
    let mut log = start();
    call(
        &mut log,
        "run",
        "shell",
        json!({"action":"run","command":"x"}),
    );
    push(
        &mut log,
        "message",
        json!({"role":"tool","tool_call_id":"run","text":"{\"id\":\"p\",\"output\":\"fragment", "facts":{"shell":{"id":"p","background":true,"truncated":true}}}),
    );
    call(&mut log, "poll", "shell", json!({"action":"poll","id":"p"}));
    let mut o = obs("p", "tail", false);
    o["truncated"] = json!(true);
    result(&mut log, "poll", &o);
    let t = replay(&log);
    let p = t.shells.process((0, 0)).unwrap();
    assert_eq!(p.observations[0].output, None);
    assert_eq!(p.observations[0].running, Some(true));
    assert!(p.observations.iter().all(|o| o.truncated));
    assert_eq!(p.observations[1].output.as_deref(), Some("tail"));
}

#[test]
fn failed_origin_removed_and_absent_status_not_inferred() {
    let mut log = start();
    call(
        &mut log,
        "bad",
        "shell",
        json!({"action":"run","command":"bad"}),
    );
    let before = replay(&log).shells.revision();
    push(
        &mut log,
        "message",
        json!({"role":"tool","tool_call_id":"bad","failed":true,"text":"error"}),
    );
    let t = replay(&log);
    assert!(t.shells.process((0, 0)).is_none());
    assert!(t.shells.revision() > before);
    call(
        &mut log,
        "old",
        "shell",
        json!({"action":"run","command":"old"}),
    );
    result(&mut log, "old", &json!({"id":"old","output":"bytes"}));
    let t = replay(&log);
    let o = &t.shells.process((0, 1)).unwrap().observations[0];
    assert_eq!(o.running, None);
    assert_eq!(o.exit_code, None);
}

#[test]
fn facts_status_is_authoritative_and_rejected_events_do_not_change_index() {
    let mut log = start();
    call(
        &mut log,
        "run",
        "shell",
        json!({"action":"run","command":"x"}),
    );
    push(
        &mut log,
        "message",
        json!({"role":"tool","tool_call_id":"run",
        "text":obs("p","bytes",true).to_string(),
        "facts":{"shell":{"id":"p","background":false,"exit_code":7}}}),
    );
    let mut t = replay(&log);
    let o = &t.shells.process((0, 0)).unwrap().observations[0];
    assert_eq!(o.running, Some(false));
    assert_eq!(o.exit_code, Some(7));
    let before = t.shells.clone();
    let mut rejected = log.last().unwrap().clone();
    rejected.seq += 2;
    t.push(&rejected);
    assert_eq!(t.shells, before);
}

#[test]
fn pending_known_controls_are_consumed_then_failed_controls_become_ordinary() {
    for action in ["poll", "stop"] {
        let mut log = start();
        call(
            &mut log,
            "run",
            "shell",
            json!({"action":"run","command":"x"}),
        );
        result(&mut log, "run", &obs("p", "start", true));
        push(&mut log, "turn.end", json!({"id":"t","status":"done"}));
        push(&mut log, "turn.start", json!({"id":"next"}));
        let before = replay(&log).shells.revision();
        call(
            &mut log,
            "control",
            "shell",
            json!({"action":action,"id":"p"}),
        );
        let pending = replay(&log);
        let process = pending
            .shells
            .process((1, 0))
            .expect("known pending control consumed");
        assert_eq!(process.origin, (0, 0));
        assert_eq!(process.observations.len(), 1);
        assert!(process.revision > before);
        assert_eq!(pending.shells.last_changed_entry(), Some(0));
        push(
            &mut log,
            "message",
            json!({"role":"tool","tool_call_id":"control","failed":true,"text":"error"}),
        );
        let failed = replay(&log);
        assert!(failed.shells.process((1, 0)).is_none());
        assert!(failed.shells.revision() > pending.shells.revision());
        assert_eq!(failed.shells.last_changed_entry(), Some(0));
        assert_eq!(failed.shells.process((0, 0)).unwrap().observations.len(), 1);
    }
}

#[test]
fn mismatched_pending_result_restores_ordinary_row_without_inventing_output() {
    let mut log = start();
    call(
        &mut log,
        "run",
        "shell",
        json!({"action":"run","command":"x"}),
    );
    result(&mut log, "run", &obs("p", "start", true));
    call(&mut log, "poll", "shell", json!({"action":"poll","id":"p"}));
    let pending = replay(&log);
    assert!(pending.shells.process((0, 1)).is_some());
    result(&mut log, "poll", &obs("other", "unrelated", false));
    let t = replay(&log);
    assert!(t.shells.process((0, 1)).is_none());
    let p = t.shells.process((0, 0)).unwrap();
    assert_eq!(p.id, "p");
    assert_eq!(p.observations.len(), 1);
    assert_eq!(p.observations[0].running, Some(true));
    assert!(p.revision > pending.shells.revision());
}

#[test]
fn legacy_run_and_repeated_results_preserve_first_observation_and_provenance() {
    for args in [json!({"command":"x"}), json!({"action":"","command":"x"})] {
        let mut log = start();
        call(&mut log, "run", "shell", args);
        result(&mut log, "run", &obs("p", "once", true));
        call(&mut log, "poll", "shell", json!({"action":"poll","id":"p"}));
        result(&mut log, "poll", &obs("p", "twice", false));
        let before = replay(&log);
        result(&mut log, "run", &obs("other", "replacement", false));
        result(&mut log, "poll", &obs("p", "twice", false));
        let after = replay(&log);
        assert_eq!(after.shells, before.shells);
        assert_eq!(after.entries, before.entries);
        let p = after.shells.process((0, 0)).unwrap();
        assert_eq!(p.observations.len(), 2);
        assert_eq!(p.observations[0].at, (0, 0));
        assert_eq!(p.observations[0].seq, 4);
        assert_eq!(p.observations[1].at, (0, 1));
        assert_eq!(p.observations[1].seq, 6);
    }
}

#[test]
fn default_false_background_does_not_invent_completion() {
    for (text, expected) in [
        ("unavailable".to_string(), None),
        (json!({"id":"p","output":"bytes"}).to_string(), None),
        (obs("p", "bytes", true).to_string(), Some(true)),
    ] {
        let mut log = start();
        call(
            &mut log,
            "run",
            "shell",
            json!({"action":"run","command":"x"}),
        );
        push(
            &mut log,
            "message",
            json!({"role":"tool","tool_call_id":"run",
            "text":text,"facts":{"shell":{"id":"p"}}}),
        );
        let t = replay(&log);
        let o = &t.shells.process((0, 0)).unwrap().observations[0];
        assert_eq!(o.running, expected);
        assert_eq!(o.exit_code, None);
    }
}

#[test]
fn conflicting_origin_cannot_steal_session_process_id() {
    let mut log = start();
    call(
        &mut log,
        "first",
        "shell",
        json!({"action":"run","command":"first"}),
    );
    result(&mut log, "first", &obs("p", "first", true));
    call(
        &mut log,
        "second",
        "shell",
        json!({"action":"run","command":"second"}),
    );
    result(&mut log, "second", &obs("p", "unrelated", false));
    call(&mut log, "poll", "shell", json!({"action":"poll","id":"p"}));
    result(&mut log, "poll", &obs("p", "tail", false));
    let t = replay(&log);
    assert!(t.shells.process((0, 1)).is_none());
    let p = t.shells.process((0, 2)).unwrap();
    assert_eq!(p.origin, (0, 0));
    assert_eq!(p.observations.len(), 2);
    assert_eq!(p.observations[1].output.as_deref(), Some("tail"));
    let isolated = replay(&start());
    assert!(isolated.shells.process((0, 0)).is_none());
}

#[test]
fn failed_and_interrupted_observations_keep_evidence_but_skipped_do_not() {
    for flag in ["failed", "interrupted", "skipped"] {
        let mut log = start();
        call(
            &mut log,
            "run",
            "shell",
            json!({"action":"run","command":"x"}),
        );
        result(&mut log, "run", &obs("p", "start", true));
        call(&mut log, "poll", "shell", json!({"action":"poll","id":"p"}));
        let mut message = json!({"role":"tool","tool_call_id":"poll",
            "text":obs("p", "evidence", false).to_string()});
        message[flag] = json!(true);
        push(&mut log, "message", message);
        let t = replay(&log);
        let p = t.shells.process((0, 0)).unwrap();
        assert_eq!(p.observations.len(), if flag == "skipped" { 1 } else { 2 });
        assert_eq!(t.shells.process((0, 1)).is_none(), flag == "skipped");
    }
}

#[test]
fn large_conflicting_identity_rejects_even_when_output_is_invalid() {
    let large = "x".repeat(256 * 1024);
    for text in [
        obs("other", &large, true).to_string(),
        json!({"id":"other","output":[large],"running":true}).to_string(),
    ] {
        let mut log = start();
        call(&mut log, "run", "shell", json!({"command":"x"}));
        result(&mut log, "run", &obs("p", "start", true));
        call(&mut log, "poll", "shell", json!({"action":"poll","id":"p"}));
        push(
            &mut log,
            "message",
            json!({"role":"tool","tool_call_id":"poll",
            "text":text,"facts":{"shell":{"id":"p","background":true}}}),
        );
        let t = replay(&log);
        assert!(t.shells.process((0, 1)).is_none());
        let p = t.shells.process((0, 0)).unwrap();
        assert_eq!(p.observations.len(), 1);
        assert_eq!(p.observations[0].output.as_deref(), Some("start"));
    }
}

#[test]
fn identity_alone_does_not_make_incomplete_json_an_observation() {
    for text in [
        r#"{"id":"p"}"#,
        r#"{"id":"p","output":null}"#,
        r#"{"id":"p","output":"bytes"} trailing"#,
    ] {
        let mut log = start();
        call(&mut log, "run", "shell", json!({"command":"x"}));
        push(
            &mut log,
            "message",
            json!({"role":"tool","tool_call_id":"run","text":text}),
        );
        assert!(replay(&log).shells.process((0, 0)).is_none());
    }
}

#[test]
fn escaped_json_identity_matches_known_process() {
    let mut log = start();
    call(&mut log, "run", "shell", json!({"command":"x"}));
    result(&mut log, "run", &obs("p", "start", true));
    call(&mut log, "poll", "shell", json!({"action":"poll","id":"p"}));
    push(
        &mut log,
        "message",
        json!({"role":"tool","tool_call_id":"poll",
        "text":r#"{"id":"\u0070","output":"tail","running":false}"#}),
    );
    let t = replay(&log);
    let p = t.shells.process((0, 1)).unwrap();
    assert_eq!(p.id, "p");
    assert_eq!(p.observations[1].output.as_deref(), Some("tail"));
}

#[test]
fn facts_without_complete_json_identity_keep_output_unavailable() {
    for text in [
        r#"{"output":"bytes","running":true}"#,
        r#"{"id":null,"output":"bytes","running":true}"#,
        r#"{"id":"p","id":"p","output":"bytes"}"#,
    ] {
        let mut log = start();
        call(&mut log, "run", "shell", json!({"command":"x"}));
        push(
            &mut log,
            "message",
            json!({"role":"tool","tool_call_id":"run",
            "text":text,"facts":{"shell":{"id":"p","background":true}}}),
        );
        let t = replay(&log);
        let o = &t.shells.process((0, 0)).unwrap().observations[0];
        assert_eq!(o.output, None);
        assert_eq!(o.running, Some(true));
        assert!(o.truncated);
    }
}

#[test]
fn partial_facts_leave_the_exit_code_to_the_observation() {
    let mut log = start();
    call(
        &mut log,
        "run",
        "shell",
        json!({"action":"run","command":"false"}),
    );
    push(
        &mut log,
        "message",
        json!({"role":"tool","tool_call_id":"run","text":json!({"id":"p","output":"","running":false,"exit_code":3}).to_string(),"facts":{"shell":{"id":"p"}}}),
    );
    let transcript = replay(&log);
    let process = transcript.shells.process((0, 0)).unwrap();
    assert_eq!(process.observations.last().unwrap().exit_code, Some(3));
}

#[test]
fn background_index_is_incremental_evidence_not_current_liveness() {
    let mut log = start();
    call(&mut log, "sync", "shell", json!({"command":"sync"}));
    result(&mut log, "sync", &obs("sync", "done", false));
    call(&mut log, "unknown", "shell", json!({"command":"unknown"}));
    result(
        &mut log,
        "unknown",
        &json!({"id":"p","output":"status unknown"}),
    );
    assert_eq!(replay(&log).shells.observed_backgrounds().count(), 0);
    call(&mut log, "poll", "shell", json!({"action":"poll","id":"p"}));
    result(&mut log, "poll", &obs("p", "running", true));
    let running = replay(&log);
    assert_eq!(
        running
            .shells
            .observed_backgrounds()
            .map(|p| p.origin)
            .collect::<Vec<_>>(),
        [(0, 1)]
    );
    call(&mut log, "done", "shell", json!({"action":"poll","id":"p"}));
    result(&mut log, "done", &obs("p", "complete", false));
    let completed = replay(&log);
    assert_eq!(
        completed
            .shells
            .observed_backgrounds()
            .map(|p| p.origin)
            .collect::<Vec<_>>(),
        [(0, 1)]
    );
    assert_eq!(
        completed
            .shells
            .observed_backgrounds()
            .next()
            .unwrap()
            .observations
            .len(),
        3
    );
    assert_eq!(
        Transcript::default().shells.observed_backgrounds().count(),
        0
    );
}
