use ev_protocol::{Event, State, Transcript, companion_id};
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

fn fact(id: &str, text: &str) -> Value {
    json!({"id": id, "level": "session", "scope": ROOT, "text": text})
}

#[test]
fn memory_index_keeps_first_recall_last_write_and_order() {
    let events = [
        event(1, "session", json!({"id": ROOT, "cwd": "/work"})),
        event(2, "turn.start", json!({"id": "turn"})),
        event(
            3,
            "message",
            json!({"role": "assistant", "tool_calls": [
            {"id": "write-a", "name": "memory", "arguments": {}},
            {"id": "write-b", "name": "memory", "arguments": {}}]}),
        ),
        event(
            4,
            "message",
            json!({"role": "user", "memory": {"facts": [fact("a", "first"), fact("b", "unchanged")]}}),
        ),
        event(
            5,
            "message",
            json!({"role": "tool", "tool_call_id": "write-a", "text": "written",
            "facts": {"memory": {"action": "add", "facts": [fact("a", "written"), fact("c", "created")]}}}),
        ),
        event(
            6,
            "message",
            json!({"role": "user", "memory": {"facts": [fact("a", "latest"), fact("d", "new recall")]}}),
        ),
        event(
            7,
            "message",
            json!({"role": "tool", "tool_call_id": "write-b", "failed": true,
            "facts": {"memory": {"action": "add", "facts": [fact("b", "must not replace")]}}}),
        ),
        event(
            8,
            "message",
            json!({"role": "assistant", "tool_calls": [
            {"id": "find", "name": "memory", "arguments": {}}]}),
        ),
        event(
            9,
            "message",
            json!({"role": "tool", "tool_call_id": "find", "text": "search results",
            "facts": {"memory": {"action": "search", "facts": [fact("a", "latest"), fact("e", "search match")]}}}),
        ),
    ];
    let transcript = Transcript::from_events(&events);
    assert_eq!(transcript.state.last_seq, 9);
    assert_eq!(
        transcript
            .memory
            .iter()
            .map(|seen| seen.fact.id.as_str())
            .collect::<Vec<_>>(),
        ["a", "b", "c", "d", "e"]
    );
    let first = &transcript.memory[0];
    assert_eq!(first.fact.text, "latest");
    assert_eq!(first.recalled, Some((0, 2)));
    assert_eq!(first.written, Some((0, 0)));
    assert_eq!(first.action, "add");
    assert_eq!(transcript.memory[1].fact.text, "unchanged");
    assert_eq!(transcript.memory[1].written, None);
    assert_eq!(transcript.memory[2].recalled, None);
    assert_eq!(transcript.memory[2].written, Some((0, 0)));
    let found = &transcript.memory[4];
    assert_eq!(found.fact.text, "search match");
    assert_eq!(found.recalled, Some((0, 4)));
    assert_eq!(found.written, None);
    assert_eq!(found.action, "");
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
