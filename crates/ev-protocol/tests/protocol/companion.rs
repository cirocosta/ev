use ev_protocol::{Event, Label, State, companion_id};
use serde_json::{Value, json};

const ROOT: &str = "11111111111111111111111111111111";
const TIME: &str = "2026-10-18T12:00:00Z";

fn event(seq: u64, kind: &str, payload: Value) -> Event {
    let mut value = json!({"seq":seq,"time":TIME,"type":kind});
    value[kind] = payload;
    serde_json::from_value(value).unwrap()
}

fn state() -> State {
    let mut state = State::default();
    state
        .apply(&event(1, "session", json!({"id":ROOT,"cwd":"/work"})))
        .unwrap();
    source(&mut state, 2);
    state
}

fn source(state: &mut State, seq: u64) {
    state
        .apply(&event(
            seq,
            "input",
            json!({"id":format!("input-{seq}"),"mode":"queue","text":"work"}),
        ))
        .unwrap();
}

fn observation(base: u64, through: u64, exchange: &str, id: &str) -> Value {
    json!({"companion":companion_id(ROOT),"exchange":exchange,"base":base,"through":through,
        "label":{"title":"Generated title","summary":"Current summary","state":"working"},
        "milestones":[{"id":id,"seq":through,"time":TIME,"title":"Evidence recorded","detail":"A short detail"}]})
}

#[test]
fn old_labels_default_projection_and_milestones_round_trip() {
    let old: Label = serde_json::from_value(json!({"summary":"Legacy"})).unwrap();
    assert_eq!(old.timeline, []);
    assert_eq!(old.through, 0);
    let label: Label = serde_json::from_value(json!({"through":42,"timeline":[{
        "id":"exchange:0","seq":41,"time":"2026-10-18T12:00:00.123456789+02:00",
        "title":"A milestone","detail":"Evidence, not instructions"}]}))
    .unwrap();
    assert_eq!(label.through, 42);
    assert_eq!(label.timeline[0].seq, 41);
    assert_eq!(
        label,
        serde_json::from_value(serde_json::to_value(&label).unwrap()).unwrap()
    );
}

#[test]
fn observation_replay_upserts_and_retry_does_not_regress_sidebar() {
    let mut state = state();
    state
        .apply(&event(
            3,
            "meta",
            json!({"title":"Human title","description":"Human description"}),
        ))
        .unwrap();
    let first = observation(0, 2, "first", "first:0");
    state
        .apply(&event(4, "observation", first.clone()))
        .unwrap();
    source(&mut state, 5);
    let mut amend = observation(2, 5, "second", "first:0");
    amend["milestones"][0]["title"] = "Amended evidence".into();
    state.apply(&event(6, "observation", amend)).unwrap();
    state.apply(&event(7, "observation", first)).unwrap();
    let label = state.label.as_ref().unwrap();
    assert_eq!(label.through, 5);
    assert_eq!(label.timeline.len(), 1);
    assert_eq!(label.timeline[0].title, "Amended evidence");
    assert_eq!(state.meta.title.as_ref().unwrap().text, "Human title");
    assert!(state.turn.is_none());
    assert_eq!(state.queue().len(), 2);
}

#[test]
fn malformed_observations_are_atomic() {
    let valid = observation(0, 2, "first", "first:0");
    let mut invalid = Vec::new();
    for (field, value) in [
        ("base", json!(1)),
        ("through", json!(3)),
        ("companion", json!(ROOT)),
        ("exchange", json!("")),
    ] {
        let mut bad = valid.clone();
        bad[field] = value;
        invalid.push(bad);
    }
    for (field, value) in [
        ("seq", json!(1)),
        ("time", json!("2026-10-18T12:00:01Z")),
        ("id", json!("model-owned")),
        ("title", json!("")),
        ("title", json!("  \n\t ")),
        ("detail", json!("x".repeat(1025))),
    ] {
        let mut bad = valid.clone();
        bad["milestones"][0][field] = value;
        invalid.push(bad);
    }
    let mut bad = valid.clone();
    bad["label"]["through"] = json!(99);
    invalid.push(bad);
    let mut bad = valid.clone();
    bad["label"]["title"] = json!("  \n\t ");
    invalid.push(bad);
    let mut bad = valid.clone();
    bad["label"]["briefing"] = json!("b".repeat(1025));
    invalid.push(bad);
    let mut bad = valid;
    let duplicate = bad["milestones"][0].clone();
    bad["milestones"].as_array_mut().unwrap().push(duplicate);
    invalid.push(bad);
    for bad in invalid {
        let mut state = state();
        assert!(
            state.apply(&event(3, "observation", bad.clone())).is_err(),
            "accepted {bad}"
        );
        assert_eq!(state.last_seq, 2);
        assert!(state.label.is_none());
        assert!(state.observation.is_none());
    }
}

#[test]
fn reused_exchange_with_changed_payload_is_rejected() {
    let mut state = state();
    let first = observation(0, 2, "first", "first:0");
    state
        .apply(&event(3, "observation", first.clone()))
        .unwrap();
    let mut changed = first;
    changed["label"]["summary"] = "Different result".into();
    assert!(state.apply(&event(4, "observation", changed)).is_err());
    assert_eq!(state.last_seq, 3);
    assert_eq!(state.label.unwrap().summary, "Current summary");
}

#[test]
fn source_navigation_uses_sequences_for_inputs_calls_and_results_not_timestamps() {
    let events = [
        event(1, "session", json!({"id":ROOT,"cwd":"/work"})),
        event(
            2,
            "input",
            json!({"id":"prompt","mode":"queue","text":"work"}),
        ),
        event(3, "turn.start", json!({"id":"turn"})),
        event(
            4,
            "message",
            json!({"role":"user","input":"prompt","text":"work"}),
        ),
        event(
            5,
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"call","name":"shell","arguments":"{}"}]}),
        ),
        event(
            6,
            "message",
            json!({"role":"tool","tool_call_id":"call","text":"recorded result"}),
        ),
        event(7, "message", json!({"role":"assistant","text":"done"})),
    ];
    // turn.start has a snake_case payload key, unlike the event type.
    let mut events = events;
    events[2].turn_start = Some(serde_json::from_value(json!({"id":"turn"})).unwrap());
    let mut borrowed = ev_protocol::Transcript::default();
    let mut owned = ev_protocol::Transcript::default();
    for e in events {
        borrowed.push(&e);
        owned.push_owned(Box::new(e));
    }
    for transcript in [&borrowed, &owned] {
        assert_eq!(
            transcript.source(2),
            Some((0, 0)),
            "input follows delivered message"
        );
        assert_eq!(transcript.source(4), Some((0, 0)));
        assert_eq!(
            transcript.source(5),
            Some((0, 1)),
            "tool-only assistant has source"
        );
        assert_eq!(
            transcript.source(6),
            Some((0, 1)),
            "result reveals its call"
        );
        assert_eq!(transcript.source(7), Some((0, 2)));
        assert_eq!(transcript.source(99), None, "do not invent a source");
        assert_eq!(transcript.state.last_seq, 7);
    }
}

#[test]
fn operational_turn_sources_validate_exact_recorded_timestamps() {
    for kind in ["turn.start", "turn.end"] {
        let mut state = state();
        let mut start = event(3, "turn.start", json!({}));
        start.turn_start = Some(serde_json::from_value(json!({"id":"turn"})).unwrap());
        state.apply(&start).unwrap();
        let seq = if kind == "turn.end" {
            let mut end = event(4, kind, json!({}));
            end.turn_end =
                Some(serde_json::from_value(json!({"id":"turn","status":"done"})).unwrap());
            state.apply(&end).unwrap();
            4
        } else {
            3
        };
        let mut bad = observation(0, seq, "turn", "turn:0");
        bad["milestones"][0]["time"] = json!("2026-10-18T12:00:01Z");
        assert!(state.apply(&event(seq + 1, "observation", bad)).is_err());
        state
            .apply(&event(
                seq + 1,
                "observation",
                observation(0, seq, "turn", "turn:0"),
            ))
            .unwrap();
        assert_eq!(state.label.unwrap().through, seq);
    }
}

#[test]
fn input_source_survives_rejected_duplicate_and_delivery() {
    for owned in [false, true] {
        let mut transcript = ev_protocol::Transcript::default();
        let mut start = event(4, "turn.start", json!({}));
        start.turn_start = Some(serde_json::from_value(json!({"id":"turn"})).unwrap());
        let events = [
            event(1, "session", json!({"id":ROOT,"cwd":"/work"})),
            event(
                2,
                "input",
                json!({"id":"prompt","mode":"queue","text":"work"}),
            ),
            event(
                3,
                "input",
                json!({"id":"prompt","mode":"queue","text":"duplicate"}),
            ),
            start,
            event(
                5,
                "message",
                json!({"role":"user","input":"prompt","text":"work"}),
            ),
        ];
        for e in events {
            if owned {
                transcript.push_owned(Box::new(e));
            } else {
                transcript.push(&e);
            }
        }
        assert!(transcript.state.seen("prompt"));
        assert_eq!(transcript.state.queue(), []);
        assert_eq!(transcript.state.input_source("prompt"), Some(2));
        assert_eq!(transcript.source(2), transcript.source(5));
        assert!(transcript.source(2).is_some());
        assert_eq!(transcript.source(3), None);
        assert_eq!(transcript.source(u64::MAX), None);
    }
}

#[test]
fn summary_freshness_follows_source_not_observer_or_metadata_events() {
    let mut state = state();
    assert_eq!(state.source_seq(), 2);
    state
        .apply(&event(
            3,
            "observation",
            observation(0, 2, "first", "first:0"),
        ))
        .unwrap();
    state
        .apply(&event(4, "meta", json!({"title":"Human title"})))
        .unwrap();
    assert_eq!(state.source_seq(), state.label.as_ref().unwrap().through);
    source(&mut state, 5);
    assert_eq!(state.source_seq(), 5);
    assert_eq!(state.label.as_ref().unwrap().through, 2);
    assert!(
        state
            .apply(&event(
                6,
                "input",
                json!({"id":"input-5","mode":"queue","text":"duplicate"})
            ))
            .is_err()
    );
    assert_eq!(state.source_seq(), 5);
}

#[test]
fn observation_sources_remain_sorted_across_recovery_gaps() {
    let mut state = state();
    assert!(state.skip(3));
    source(&mut state, 4);
    assert!(
        state
            .apply(&event(5, "observation", observation(0, 3, "gap", "gap:0")))
            .is_err()
    );
    let mut bad = observation(0, 4, "valid", "valid:0");
    bad["milestones"][0]["seq"] = json!(3);
    assert!(state.apply(&event(5, "observation", bad)).is_err());
    state
        .apply(&event(
            5,
            "observation",
            observation(0, 4, "valid", "valid:0"),
        ))
        .unwrap();
    assert_eq!(state.label.unwrap().through, 4);
}

#[test]
fn distinct_milestones_share_evidence_and_amend_without_losing_identity() {
    let mut state = state();
    let mut first = observation(0, 2, "first", "first:0");
    let mut second = first["milestones"][0].clone();
    second["id"] = "first:1".into();
    first["milestones"].as_array_mut().unwrap().push(second);
    state.apply(&event(3, "observation", first)).unwrap();
    source(&mut state, 4);
    let amend = observation(2, 4, "amend", "first:0");
    state.apply(&event(5, "observation", amend)).unwrap();
    let timeline = &state.label.as_ref().unwrap().timeline;
    assert_eq!(timeline.len(), 2);
    assert_eq!((timeline[0].id.as_str(), timeline[0].seq), ("first:0", 4));
    assert_eq!((timeline[1].id.as_str(), timeline[1].seq), ("first:1", 2));
}

#[test]
fn observation_owner_guards_preserve_closed_retry_identity() {
    for extra in [
        json!({"parent":{"session":"22222222222222222222222222222222","call":"delegate"}}),
        json!({"companion":{"root":"22222222222222222222222222222222"}}),
    ] {
        let mut header = json!({"id":ROOT,"cwd":"/work"});
        for (key, value) in extra.as_object().unwrap() {
            header[key] = value.clone();
        }
        let mut state = State::default();
        state.apply(&event(1, "session", header)).unwrap();
        assert!(state.session.parent.is_some() || state.session.companion.is_some());
        source(&mut state, 2);
        assert_eq!(
            state
                .apply(&event(
                    3,
                    "observation",
                    observation(0, 2, "first", "first:0")
                ))
                .unwrap_err()
                .to_string(),
            "event 3: invalid observation owner"
        );
    }
    let mut state = state();
    let first = observation(0, 2, "first", "first:0");
    state
        .apply(&event(3, "observation", first.clone()))
        .unwrap();
    state.apply(&event(4, "close", json!({}))).unwrap();
    assert!(state.closed);
    state
        .apply(&event(5, "observation", first.clone()))
        .unwrap();
    let mut changed = first;
    changed["label"]["summary"] = json!("changed");
    assert_eq!(
        state
            .apply(&event(6, "observation", changed))
            .unwrap_err()
            .to_string(),
        "event 6: exchange identity reused"
    );
    assert_eq!(
        state
            .apply(&event(6, "observation", observation(2, 2, "new", "new:0")))
            .unwrap_err()
            .to_string(),
        "event 6: invalid observation owner"
    );
}

fn called(mut observation: Value, model: &str, usage: Value) -> Value {
    observation["call"] = json!({"model":model});
    observation["call"]["usage"] = usage;
    observation
}

#[test]
fn companion_calls_fold_into_a_figure_apart_from_the_sessions_usage() {
    let mut state = state();
    let mut start = event(3, "turn.start", json!({}));
    start.turn_start = Some(serde_json::from_value(json!({"id":"turn"})).unwrap());
    state.apply(&start).unwrap();
    let mut end = event(4, "turn.end", json!({}));
    end.turn_end = Some(
        serde_json::from_value(json!({"id":"turn","status":"done",
            "usage":{"input_tokens":100,"output_tokens":10,"cost_usd":0.5}}))
        .unwrap(),
    );
    state.apply(&end).unwrap();
    let own = state.usage;
    let first = called(
        observation(0, 4, "first", "first:0"),
        "small",
        json!({"input_tokens":1000,"output_tokens":20,"cached_input_tokens":600,"cost_usd":0.002}),
    );
    state
        .apply(&event(5, "observation", first.clone()))
        .unwrap();
    source(&mut state, 6);
    state
        .apply(&event(
            7,
            "observation",
            called(
                observation(4, 6, "second", "second:0"),
                "small",
                json!({"input_tokens":500,"output_tokens":5,"cost_usd":0.001}),
            ),
        ))
        .unwrap();
    source(&mut state, 8);
    // a model without a reported cost adds its tokens alone.
    state
        .apply(&event(
            9,
            "observation",
            called(
                observation(6, 8, "third", "third:0"),
                "other",
                json!({"input_tokens":7,"output_tokens":3}),
            ),
        ))
        .unwrap();
    // a publication recorded again is the same call.
    state.apply(&event(10, "observation", first)).unwrap();

    assert_eq!(state.usage, own, "the session's usage is its turns'");
    let figure = &state.companion_usage;
    assert_eq!(figure.calls, 3);
    assert_eq!(
        (figure.usage.input_tokens, figure.usage.output_tokens),
        (1507, 28)
    );
    assert_eq!(figure.usage.cached_input_tokens, 600);
    assert!((figure.usage.cost_usd - 0.003).abs() < 1e-12);
    let models: Vec<_> = figure
        .models
        .iter()
        .map(|m| {
            (
                m.model.as_str(),
                m.calls,
                m.usage.input_tokens,
                m.usage.output_tokens,
            )
        })
        .collect();
    assert_eq!(models, [("small", 2, 1500, 25), ("other", 1, 7, 3)]);
    // an unreported cost is left out where the figure is written.
    assert_eq!(
        serde_json::to_value(&figure.models[1]).unwrap(),
        json!({"model":"other","calls":1,"usage":{"input_tokens":7,"output_tokens":3}})
    );
}

#[test]
fn observations_without_a_call_fold_to_no_companion_usage() {
    let mut state = state();
    state
        .apply(&event(
            3,
            "observation",
            observation(0, 2, "first", "first:0"),
        ))
        .unwrap();
    assert!(state.label.is_some());
    assert!(state.companion_usage.is_empty());
    assert_eq!(
        state.companion_usage,
        ev_protocol::CompanionUsage::default()
    );
}

#[test]
fn a_refused_observation_adds_no_companion_usage() {
    let mut state = state();
    let mut bad = called(
        observation(0, 2, "first", "first:0"),
        "small",
        json!({"input_tokens":9}),
    );
    bad["base"] = json!(1);
    assert!(state.apply(&event(3, "observation", bad)).is_err());
    assert!(state.companion_usage.is_empty());
}
