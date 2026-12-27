use ev_protocol::{Event, State, companion_id};
use serde_json::{Value, json};

const ROOT: &str = "11111111111111111111111111111111";
const AT: &str = "2026-10-18T12:00:00Z";

fn event(seq: u64, kind: &str, payload: Value) -> Event {
    let mut value = json!({"seq": seq, "time": AT, "type": kind});
    value[kind.replace('.', "_")] = payload;
    serde_json::from_value(value).unwrap()
}

fn state() -> State {
    let mut state = State::default();
    state
        .apply(&event(1, "session", json!({"id": ROOT, "cwd": "/work"})))
        .unwrap();
    state
        .apply(&event(
            2,
            "input",
            json!({"id": "first", "mode": "queue", "text": "work"}),
        ))
        .unwrap();
    state
}

fn observation(count: usize, exchange: &str) -> Value {
    let milestones: Vec<_> = (0..count)
        .map(|index| {
            json!({"id": format!("{exchange}:{index}"), "seq": 2, "time": AT,
            "title": "Recorded evidence", "detail": "Detail"})
        })
        .collect();
    json!({"companion": companion_id(ROOT), "exchange": exchange, "base": 0, "through": 2,
        "label": {"title": "Title", "state": "working"}, "milestones": milestones})
}

#[test]
fn observation_indices_remain_canonical_and_bounded() {
    for count in 1..=8 {
        for shift in 0..count {
            let mut publication = observation(count, "exchange:part");
            for index in 0..count {
                publication["milestones"][index]["id"] =
                    format!("exchange:part:{}", (index + shift) % count).into();
            }
            state()
                .apply(&event(3, "observation", publication))
                .unwrap();
        }
        for suffix in ["", "00", "+0", "-0", "8", "9", "10", "0x", "0:0", "٠"] {
            let mut publication = observation(count, "exchange:part");
            publication["milestones"][0]["id"] = format!("exchange:part:{suffix}").into();
            let mut state = state();
            let error = state
                .apply(&event(3, "observation", publication))
                .unwrap_err();
            assert!(error.message.contains("host assigned"), "{suffix}: {error}");
            assert_eq!(state.last_seq, 2);
            assert!(state.label.is_none());
        }
    }
}

#[test]
fn rejected_observation_keeps_the_existing_timeline() {
    let mut state = state();
    state
        .apply(&event(3, "observation", observation(8, "first")))
        .unwrap();
    state
        .apply(&event(
            4,
            "input",
            json!({"id": "next", "mode": "queue", "text": "continue"}),
        ))
        .unwrap();
    let label = state.label.clone();
    let accepted = state.observation.clone();
    let mut rejected = observation(1, "next");
    rejected["base"] = 2.into();
    rejected["through"] = 4.into();
    rejected["milestones"][0]["seq"] = 4.into();
    rejected["milestones"][0]["detail"] = "x".repeat(1025).into();
    assert!(state.apply(&event(5, "observation", rejected)).is_err());
    assert_eq!(state.last_seq, 4);
    assert_eq!(state.label, label);
    assert_eq!(state.observation, accepted);
}

#[test]
fn duplicate_checks_keep_milestone_error_precedence() {
    let mut publication = observation(2, "batch");
    publication["milestones"][1]["id"] = "batch:0".into();
    publication["milestones"][1]["time"] = "2026-10-18T12:00:01Z".into();
    let error = state()
        .apply(&event(3, "observation", publication))
        .unwrap_err();
    assert!(error.message.contains("source evidence"), "{error}");
}

#[test]
fn child_ids_keep_concatenation_and_hex_contract() {
    use sha2::{Digest as _, Sha256};
    for (parent, call) in [
        ("", ""),
        ("root", "call"),
        ("root/part", "/call"),
        ("界", "e\u{301}"),
        ("root\0", "call\n"),
    ] {
        let expected = format!("{:x}", Sha256::digest(format!("{parent}/{call}")));
        assert_eq!(ev_protocol::child_id(parent, call), expected[..32]);
    }
}

#[test]
fn companion_ids_keep_the_domain_prefix_and_hex_contract() {
    use sha2::{Digest as _, Sha256};
    for root in ["", ROOT, "root/part", "界e\u{301}", "root\0with\ncontrols"] {
        let expected = format!("{:x}", Sha256::digest(format!("ev companion\0{root}")));
        assert_eq!(companion_id(root), expected[..32]);
    }
}

#[test]
fn review_regression_observations_can_cite_historical_approvals_and_decisions() {
    for (kind, payload) in [
        ("approval", json!({"id":"a", "tool":"shell"})),
        ("decision", json!({"approval":"a", "approved":true})),
    ] {
        let mut state = state();
        state
            .apply(&event(3, "approval", json!({"id":"a", "tool":"shell"})))
            .unwrap();
        state.apply(&event(4, kind, payload)).unwrap();
        let mut publication = observation(1, "historical");
        publication["through"] = 4.into();
        publication["milestones"][0]["seq"] = 4.into();
        state.apply(&event(5, "observation", publication)).unwrap();
    }
}
