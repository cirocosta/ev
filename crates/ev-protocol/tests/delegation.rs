use ev_protocol::{Entry, Event, Item, Transcript, child_id};
use serde_json::{Value, json};

fn apply(t: &mut Transcript, kind: &str, payload: Value) {
    let mut e = json!({"seq": t.state.last_seq + 1, "time":"2026-10-18T10:00:00Z", "type": kind});
    e[kind.replace('.', "_")] = payload;
    t.push(&serde_json::from_value::<Event>(e).unwrap());
}
fn setup() -> (Transcript, String) {
    let mut t = Transcript::default();
    apply(&mut t, "session", json!({"id":"parent","cwd":"/tmp"}));
    apply(&mut t, "turn.start", json!({"id":"turn"}));
    apply(
        &mut t,
        "message",
        json!({"role":"assistant","tool_calls":[{"id":"call","name":"subagent","arguments":{"task":"work"}}]}),
    );
    let child = child_id("parent", "call");
    apply(
        &mut t,
        "delegation",
        json!({"action":"start","child":child,"call":"call","task":"work","permissions":"ask","status":"starting"}),
    );
    apply(
        &mut t,
        "message",
        json!({"role":"tool","tool_call_id":"call","text":"handle"}),
    );
    apply(&mut t, "turn.end", json!({"id":"turn","status":"done"}));
    (t, child)
}
#[test]
fn idle_result_updates_original_spawn_without_child_connection() {
    let (mut t, child) = setup();
    apply(
        &mut t,
        "delegation",
        json!({"action":"update","child":child,"status":"unreachable","text":"offline"}),
    );
    assert!(!t.state.delegations[0].terminal());
    apply(
        &mut t,
        "delegation",
        json!({"action":"update","child":child,"status":"done","text":"result"}),
    );
    let Entry::Turn(turn) = &t.entries[0] else {
        panic!()
    };
    let Item::Tool(tool) = &turn.items[0] else {
        panic!()
    };
    assert!(tool.result.as_ref().unwrap().text.contains("result"));
    assert!(t.state.can_stop());
    apply(&mut t, "turn.start", json!({"id":"next"}));
    apply(
        &mut t,
        "message",
        json!({"role":"user","delegation":child,"text":format!("Subagent {child} on this machine (done):\nresult")}),
    );
    assert!(t.state.delegations[0].delivered);
    assert!(
        !t.turns()
            .last()
            .unwrap()
            .items
            .iter()
            .any(|i| matches!(i, Item::User { .. }))
    );
    apply(
        &mut t,
        "message",
        json!({"role":"user","text":"human steering"}),
    );
    assert!(matches!(
        t.turns().last().unwrap().items.last(),
        Some(Item::User { .. })
    ));
    apply(&mut t, "delegation", json!({"action":"pause"}));
    let Entry::Turn(turn) = &t.entries[0] else {
        panic!()
    };
    let Item::Tool(tool) = &turn.items[0] else {
        panic!()
    };
    assert!(!tool.result.as_ref().unwrap().text.contains("paused"));
}
#[test]
fn child_approval_survives_idle_and_parent_turn_end() {
    let (mut t, child) = setup();
    apply(
        &mut t,
        "approval",
        json!({"id":"approval","call_id":"call","tool":"subagent","delegation":child}),
    );
    assert!(t.state.approval.is_some());
    apply(&mut t, "turn.start", json!({"id":"next"}));
    apply(&mut t, "turn.end", json!({"id":"next","status":"done"}));
    assert!(t.state.approval.is_some());
    apply(
        &mut t,
        "decision",
        json!({"approval":"approval","approved":true}),
    );
    assert!(t.state.approval.is_none());
}
#[test]
fn invalid_delivery_is_atomic_and_pause_only_affects_existing_children() {
    let (mut t, child) = setup();
    apply(&mut t, "turn.start", json!({"id":"next"}));
    apply(
        &mut t,
        "message",
        json!({"role":"user","delegation":child,"text":"too early"}),
    );
    assert!(!t.state.delegations[0].delivered);
    assert_eq!(t.state.messages, 2);
    apply(&mut t, "delegation", json!({"action":"pause"}));
    assert!(t.state.delegations[0].paused);
}

#[test]
fn accepted_input_resumes_paused_unfinished_delegations() {
    for mode in ["steer", "queue"] {
        let (mut t, child) = setup();
        apply(
            &mut t,
            "input",
            json!({"id":"original","mode":mode,"text":"work"}),
        );
        apply(&mut t, "delegation", json!({"action":"pause"}));
        let seq = t.state.last_seq;
        let duplicate: Event = serde_json::from_value(json!({
            "seq":seq + 1,"time":"2026-10-18T10:00:00Z","type":"input",
            "input":{"id":"original","mode":mode,"text":"work"}
        }))
        .unwrap();
        assert!(t.state.apply(&duplicate).is_err());
        assert_eq!(t.state.last_seq, seq);
        assert!(t.state.delegations[0].paused);
        assert!(!t.state.can_stop());
        apply(
            &mut t,
            "input",
            json!({"id":"resume","mode":mode,"text":"continue"}),
        );
        assert!(!t.state.delegations[0].paused);
        assert!(!t.state.delegations[0].terminal());
        assert!(t.state.can_stop());
        apply(
            &mut t,
            "delegation",
            json!({"action":"update","child":child,"status":"done","text":"result"}),
        );
        assert!(t.state.delegations[0].terminal());
        assert!(!t.state.delegations[0].delivered);
        assert!(!t.state.delegations[0].paused);
        apply(&mut t, "turn.start", json!({"id":"next"}));
        apply(
            &mut t,
            "message",
            json!({"role":"user","delegation":child,"text":format!("Subagent {child} on this machine (done):\nresult")}),
        );
        assert!(t.state.delegations[0].delivered);
    }
}

#[test]
fn voice_input_resumes_delegation_and_generated_context_stays_hidden() {
    for mode in ["steer", "queue"] {
        let (mut t, child) = setup();
        apply(&mut t, "delegation", json!({"action":"pause"}));
        assert!(t.state.delegations[0].paused);
        apply(
            &mut t,
            "input",
            json!({"id":"voice-resume","mode":mode,"text":"generated instructions",
                "voice":{"request":"voice-request","human":"run the tests","revision":1}}),
        );
        assert_eq!(t.state.title, "run the tests");
        assert!(!t.state.delegations[0].paused);
        assert!(t.state.can_stop());
        apply(
            &mut t,
            "delegation",
            json!({"action":"update","child":child,"status":"done","text":"child finished"}),
        );
        apply(&mut t, "turn.start", json!({"id":"continuation"}));
        apply(
            &mut t,
            "message",
            json!({"role":"user","voice":true,"text":"generated voice context"}),
        );
        apply(
            &mut t,
            "message",
            json!({"role":"user","delegation":child,"text":format!("Subagent {child} on this machine (done):\nchild finished")}),
        );
        assert!(t.state.delegations[0].delivered);
        assert_eq!(t.turns().last().unwrap().items.len(), 0);
        apply(
            &mut t,
            "message",
            json!({"role":"user","input":"voice-resume","text":"generated instructions"}),
        );
        let items = &t.turns().last().unwrap().items;
        assert_eq!(items.len(), 1);
        let Item::User { text, .. } = &items[0] else {
            panic!("voice input was not shown as human input")
        };
        assert_eq!(text, "run the tests");
    }
}

#[test]
fn result_text_matches_go_delegation_text() {
    let mut d = ev_protocol::DelegationState {
        child: "c1".into(),
        status: "done".into(),
        text: "out\nmore".into(),
        ..Default::default()
    };
    // event.DelegationText names this machine when the child names none.
    assert_eq!(
        d.result_text(),
        "Subagent c1 on this machine (done):\nout\nmore"
    );
    assert!(d.is_result_text("Subagent c1 on this machine (done):\nout\nmore"));
    assert!(!d.is_result_text("Subagent c1 on  (done):\nout\nmore"));
    assert!(!d.is_result_text("Subagent c1 on this machine (done):\nout"));
    d.machine = "xps".into();
    assert!(d.is_result_text("Subagent c1 on xps (done):\nout\nmore"));
    assert!(!d.is_result_text("Subagent c1 on this machine (done):\nout\nmore"));
}

#[test]
fn the_model_reads_a_report_clipped_to_the_bound() {
    let mut d = ev_protocol::DelegationState {
        child: "c1".into(),
        machine: "xps".into(),
        status: "done".into(),
        text: "x".repeat(ev_protocol::DELEGATION_REPORT_BOUND),
        ..Default::default()
    };
    // a report of exactly the bound is read whole.
    assert_eq!(d.clipped_result_text(), None);
    // one byte more is clipped to the bound, and the message says so.
    d.text.push('y');
    assert_eq!(
        d.clipped_result_text().unwrap(),
        format!(
            "Subagent c1 on xps (done):\n{}\n\n[report clipped: 8192 of 8193 bytes delivered; the full report is the final answer of session c1: read the rest with session_read, report true, after 8192]",
            "x".repeat(8192)
        )
    );
    // the bound falls inside a two-byte character, which is left out.
    d.text = format!("a{}", "é".repeat(5000));
    assert_eq!(
        d.clipped_result_text().unwrap(),
        format!(
            "Subagent c1 on xps (done):\na{}\n\n[report clipped: 8191 of 10001 bytes delivered; the full report is the final answer of session c1: read the rest with session_read, report true, after 8191]",
            "é".repeat(4095)
        )
    );
    // a failed turn's error ends the report, so the model reads the end
    // too: here 7169 bytes, then the last 1023, cut between characters.
    d.status = "error".into();
    d.text = format!("a{}\n\nprovider disconnected", "é".repeat(5000));
    assert_eq!(
        d.clipped_result_text().unwrap(),
        format!(
            "Subagent c1 on xps (error):\na{}\n[1832 bytes omitted]\n{}\n\nprovider disconnected\n\n[report clipped: 8192 of 10024 bytes delivered; the full report is the final answer of session c1: read the rest with session_read, report true, after 7169]",
            "é".repeat(3584),
            "é".repeat(500)
        )
    );
    // the journal's delivery is whole either way.
    assert!(d.is_result_text(&d.result_text()));
    assert!(!d.is_result_text(&d.clipped_result_text().unwrap()));
}

/// A delivery of `child`'s result with `report` for its body.
fn delivery(child: &str, report: &str) -> String {
    format!("Subagent {child} on this machine (done):\n{report}")
}

#[test]
fn a_delivery_holds_the_whole_report_as_an_older_fold_checks_it() {
    // 10001 bytes, over the bound the model reads.
    let report = format!("a{}", "é".repeat(5000));
    let head = format!("a{}", "é".repeat(4095));
    let deliver = |report: &str| {
        let (mut t, child) = setup();
        apply(
            &mut t,
            "delegation",
            json!({"action":"update","child":child,"status":"done","text":format!("a{}", "é".repeat(5000))}),
        );
        apply(&mut t, "turn.start", json!({"id":"next"}));
        apply(
            &mut t,
            "message",
            json!({"role":"user","delegation":child,"text":delivery(&child, report)}),
        );
        t.state.delegations[0].delivered
    };
    assert!(deliver(&report));
    // a fold built before the clip refuses anything else, so the journal
    // must never hold a cut delivery, marked or not.
    assert!(!deliver(&head));
    assert!(!deliver(&format!(
        "{head}\n\n[report clipped: 8191 of 10001 bytes delivered]"
    )));
    let state = ev_protocol::DelegationState {
        child: "c1".into(),
        status: "done".into(),
        text: report.clone(),
        ..Default::default()
    };
    assert_eq!(state.result_text(), delivery("c1", &report));
}

#[test]
fn paused_children_stay_pending_in_any_status() {
    let mut d = ev_protocol::DelegationState {
        status: "starting".into(),
        paused: true,
        ..Default::default()
    };
    for status in ["starting", "running", "unreachable"] {
        d.status = status.into();
        assert!(ev_protocol::delegation_pending(&d.call_text()), "{status}");
    }
    for status in ["done", "error", "interrupted"] {
        d.status = status.into();
        assert!(!ev_protocol::delegation_pending(&d.call_text()), "{status}");
    }
}

#[test]
fn a_compaction_request_leaves_paused_delegations_paused() {
    let (mut t, _child) = setup();
    apply(&mut t, "delegation", json!({"action":"pause"}));
    apply(
        &mut t,
        "input",
        json!({"id":"compact","mode":"queue","compact":true}),
    );
    assert!(t.state.delegations[0].paused);
    apply(
        &mut t,
        "input",
        json!({"id":"other","mode":"queue","text":"work"}),
    );
    assert!(!t.state.delegations[0].paused);
}

#[test]
fn a_stop_request_changes_nothing_an_older_reader_folds() {
    let (mut t, child) = setup();
    let (mut old, _) = setup();
    apply(
        &mut t,
        "delegation",
        json!({"action":"update","child":child,"status":"unreachable","text":"offline"}),
    );
    assert_eq!(t.state.delegations[0].stop_requested, None);
    let stop = json!({"action":"update","child":child,"status":"unreachable","text":"offline","stop":true});
    apply(&mut t, "delegation", stop.clone());
    let delegation = &t.state.delegations[0];
    assert_eq!(
        delegation.stop_requested,
        Some("2026-10-18T10:00:00Z".parse().unwrap())
    );
    assert_eq!(
        (delegation.status.as_str(), delegation.text.as_str()),
        ("unreachable", "offline")
    );
    // a reader older than the field sees an update to the same status.
    apply(
        &mut old,
        "delegation",
        json!({"action":"update","child":child,"status":"unreachable","text":"offline"}),
    );
    let mut without = stop;
    without.as_object_mut().unwrap().remove("stop");
    apply(&mut old, "delegation", without);
    let mut folded = t.state.delegations[0].clone();
    folded.stop_requested = None;
    assert_eq!(folded, old.state.delegations[0]);
    // the request is kept as the child goes on, until its task ends.
    apply(
        &mut t,
        "delegation",
        json!({"action":"update","child":child,"status":"interrupted","text":""}),
    );
    assert!(t.state.delegations[0].terminal());
}
