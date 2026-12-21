use super::*;

#[test]
fn microvm_history_requires_exact_pins_and_v1_worker() {
    let sha = "a".repeat(64);
    let mut session = json!({"id":"abc","volume":{},"pod":{
        "provider":"microvm","pool":"proof","context":"proof","namespace":"","name":"ev-abc",
        "image":format!("sha256:{sha}"),"cpu":"1","memory":"512Mi","disk":"1024",
        "workspace":crate::MICROVM_WORKSPACE,"spec":{
            "version":1,"worker_version":1,"firecracker_sha256":sha,"kernel_sha256":sha,
            "rootfs_sha256":sha,"boot_args":"quiet","cpus":1,"memory_mib":512,"disk_bytes":1024
        }
    }});
    check_pod(&session).unwrap();
    for (key, value) in [
        ("workspace", json!("/host")),
        ("image", json!("latest")),
        ("cpu", json!("2")),
        ("env", json!({"SECRET":"value"})),
    ] {
        let mut other = session.clone();
        other["pod"][key] = value;
        assert!(check_pod(&other).is_err(), "accepted {key}");
    }
    session["pod"]["spec"]["worker_version"] = json!(2);
    check_pod(&session).unwrap();
    session["pod"]["spec"]["worker_version"] = json!(3);
    assert!(check_pod(&session).is_err());
}

fn event(state: &AuthoritativeState, kind: &str, payload_key: &str, payload: Value) -> Value {
    let mut raw = json!({"seq":state.last_seq+1,"time":"2026-10-23T12:00:00Z","type":kind});
    raw[payload_key] = payload;
    raw
}
fn apply(s: &mut AuthoritativeState, kind: &str, key: &str, p: Value) {
    s.apply(&event(s, kind, key, p)).unwrap();
}
fn state() -> AuthoritativeState {
    let mut s = AuthoritativeState::default();
    apply(
        &mut s,
        "session",
        "session",
        json!({"id":"a".repeat(32),"cwd":"/work","settings":{"provider":"codex","model":"m"}}),
    );
    s
}
fn start(s: &mut AuthoritativeState) {
    apply(s, "turn.start", "turn_start", json!({"id":"turn"}));
}

#[test]
fn open_calls_keep_positional_calls_and_their_arguments() {
    let mut values = state();
    let mut lines = values.clone();
    start(&mut values);
    start(&mut lines);
    for message in [
        json!({"role":"assistant","tool_calls":[
            ["z", "shell", {"command":"printf hello"}],
            {"id":"a","name":"read_file","arguments":{"path":"/work/README.md"}}
        ]}),
        json!({"role":"tool","text":"result without a call id"}),
    ] {
        let raw = event(&values, "message", "message", message);
        let line = Bytes::from(serde_json::to_vec(&raw).unwrap());
        values.apply(&raw).unwrap();
        lines.apply_line(&raw, &line).unwrap();
    }
    let expected = vec![
        model::ToolCall {
            id: "z".into(),
            name: "shell".into(),
            arguments: json!({"command":"printf hello"}),
        },
        model::ToolCall {
            id: "a".into(),
            name: "read_file".into(),
            arguments: json!({"path":"/work/README.md"}),
        },
    ];
    assert_eq!(values.open_calls(), expected);
    assert_eq!(lines.open_calls(), expected);

    let raw = event(
        &values,
        "message",
        "message",
        json!({"role":"tool","tool_call_id":"a","text":"answered"}),
    );
    let line = Bytes::from(serde_json::to_vec(&raw).unwrap());
    values.apply(&raw).unwrap();
    lines.apply_line(&raw, &line).unwrap();
    assert_eq!(values.open_calls(), &expected[..1]);
    assert_eq!(lines.open_calls(), &expected[..1]);
}

#[test]
fn open_calls_use_answers_from_the_retained_model_messages() {
    let mut state = state();
    start(&mut state);
    apply(
        &mut state,
        "message",
        "message",
        json!({"role":"assistant","tool_calls":[{"id":"a","name":"shell","arguments":{}}]}),
    );
    // the Value fallback unwraps the raw payload; the model line decoder
    // ignores the wrapper as an unknown message field.
    let text = r#"{"seq":4,"time":"2026-10-23T12:00:00Z","type":"message","message":{"$serde_json::private::RawValue":"{\"role\":\"tool\",\"tool_call_id\":\"a\"}"}}"#;
    state
        .apply_text(text, &Bytes::from_static(text.as_bytes()))
        .unwrap();
    assert!(state.turn_answered.contains("a"));
    assert_eq!(
        state
            .open_calls()
            .into_iter()
            .map(|c| c.id)
            .collect::<Vec<_>>(),
        ["a"]
    );
}

#[test]
fn turn_notices_are_explicit_durable_boundaries() {
    let mut s = state();
    start(&mut s);
    apply(
        &mut s,
        "settings",
        "settings",
        json!({"model":"next","effort":"high"}),
    );
    assert!(
        s.messages().is_empty(),
        "a running turn cannot see future settings"
    );
    let notice = s.turn_notice();
    assert!(notice.contains("m -> next"), "{notice}");
    assert!(notice.contains("high"), "{notice}");
    apply(
        &mut s,
        "turn.end",
        "turn_end",
        json!({"id":"turn","status":"done"}),
    );
    apply(
        &mut s,
        "turn.start",
        "turn_start",
        json!({"id":"next","notice":notice}),
    );
    assert_eq!(s.messages().len(), 1);
    assert_eq!(s.messages()[0].text, notice);
    assert_eq!(s.turn_notice(), "");
    assert_eq!(s.conversation("codex", "next")[0].text, notice);
    assert_eq!(s.conversation("codex", "next")[0].text, notice);
    apply(
        &mut s,
        "compact",
        "compact",
        json!({"start":1,"summary":"checkpoint"}),
    );
    assert_eq!(
        s.compacted_turn_notice(ReplayTarget::Native {
            provider: "codex",
            model: "next"
        }),
        Some(notice.as_str())
    );
    assert_eq!(
        s.conversation("codex", "next").len(),
        1,
        "restoration must not change message accounting"
    );
    apply(&mut s, "settings", "settings", json!({"model":"other"}));
    apply(&mut s, "settings", "settings", json!({"model":"next"}));
    assert!(
        s.turn_notice().is_empty(),
        "reverted changes do not change a turn"
    );
}

#[test]
fn the_final_answer_is_the_last_assistant_message_of_a_done_turn() {
    let mut s = state();
    let say = |s: &mut AuthoritativeState, text: &str| {
        apply(
            s,
            "message",
            "message",
            json!({"role":"assistant","text":text}),
        );
        s.last_seq
    };
    let end = |s: &mut AuthoritativeState, status: &str| {
        apply(
            s,
            "turn.end",
            "turn_end",
            json!({"id":"turn","status":status}),
        );
    };
    start(&mut s);
    say(&mut s, "looking");
    let answer = say(&mut s, "finished");
    // an open turn has no final answer yet.
    assert_eq!(s.final_answer, 0);
    end(&mut s, "done");
    assert_eq!(s.final_answer, answer);
    // a turn that did not end done, or said nothing, leaves the last one.
    for status in ["interrupted", "error"] {
        start(&mut s);
        say(&mut s, "partial");
        end(&mut s, status);
        assert_eq!(s.final_answer, answer, "{status}");
    }
    start(&mut s);
    end(&mut s, "done");
    assert_eq!(s.final_answer, answer);
    start(&mut s);
    let next = say(&mut s, "finished again");
    end(&mut s, "done");
    assert_eq!(s.final_answer, next);
}

#[test]
fn legacy_turns_do_not_insert_notices_or_shift_compaction_indices() {
    let mut s = state();
    apply(&mut s, "settings", "settings", json!({"model":"old"}));
    start(&mut s);
    apply(
        &mut s,
        "message",
        "message",
        json!({"role":"user","text":"retained"}),
    );
    apply(
        &mut s,
        "compact",
        "compact",
        json!({"start":1,"summary":"old summary"}),
    );
    assert_eq!(s.messages().len(), 1);
    assert_eq!(s.conversation("codex", "old").len(), 1);
    assert_eq!(s.turn_notice(), "");
    assert_eq!(
        s.compacted_turn_notice(ReplayTarget::Native {
            provider: "codex",
            model: "old"
        }),
        None
    );
}

#[test]
fn human_notices_follow_all_pending_tool_results_and_replay_identically() {
    let mut s = state();
    start(&mut s);
    let mut log = Vec::new();
    for (kind, key, payload) in [
        (
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"one","name":"read_file","arguments":{"path":"a"}},{"id":"two","name":"read_file","arguments":{"path":"b"}}]}),
        ),
        (
            "file.edit",
            "file_edit",
            json!({"client":"human","edit":{"path":"/work/a","added":1,"removed":0,"before_hash":"a".repeat(16),"after_hash":"b".repeat(16)}}),
        ),
        (
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"one","text":"first"}),
        ),
        (
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"two","text":"second"}),
        ),
    ] {
        let e = event(&s, kind, key, payload);
        s.apply(&e).unwrap();
        log.push(e);
        if !s.open_calls().is_empty() {
            assert!(
                !s.messages()
                    .iter()
                    .any(|message| message.text.contains("native file editor"))
            );
        }
    }
    let messages = s.messages();
    assert_eq!(
        messages
            .iter()
            .map(|message| message.role.as_str())
            .collect::<Vec<_>>(),
        ["assistant", "tool", "tool", "user"]
    );
    assert!(messages[3].text.contains("native file editor"));
    let mut replay = state();
    start(&mut replay);
    for e in log {
        replay.apply(&e).unwrap();
    }
    assert_eq!(replay, s);
}

#[test]
fn meta_revisions_fold_from_record_seqs_and_requests_are_unique() {
    // records as older servers wrote them, with no revision or request.
    let mut s = state();
    apply(&mut s, "meta", "meta", json!({"title":"A","client":"c"}));
    let first = s.last_seq;
    for title in ["B", "A"] {
        apply(&mut s, "meta", "meta", json!({"title":title,"client":"c"}));
    }
    assert_eq!(s.view.meta.title.as_ref().unwrap().text, "A");
    assert_ne!(s.view.meta.title_revision, first);
    assert_eq!(s.view.meta.title_revision, s.last_seq);
    assert_eq!(s.view.meta.description_revision, 0);
    apply(
        &mut s,
        "meta",
        "meta",
        json!({"title":"","description":"d"}),
    );
    assert_eq!(s.view.meta.title, None);
    assert_eq!(s.view.meta.title_revision, s.last_seq);
    assert_eq!(s.view.meta.description_revision, s.last_seq);

    let request = json!({"title":"E","client":"c","request":"b".repeat(32)});
    apply(&mut s, "meta", "meta", request.clone());
    assert_eq!(s.view.meta_requests[&"b".repeat(32)].seq, s.last_seq);
    let before = s.clone();
    // admission refuses what the fold would, so no such line is journaled.
    for change in [request, json!({"title":"F","request":"not-an-id"})] {
        let raw = event(&s, "meta", "meta", change);
        assert!(s.prepare(&raw).is_err());
        assert!(s.apply(&raw).is_err());
        assert_eq!(s, before);
    }
}

#[test]
fn session_update_noop_receipts_index_on_both_replay_paths() {
    let request = "a".repeat(32);
    let proposal = "b".repeat(64);
    let mut live = state();
    let mut replay = live.clone();
    start(&mut live);
    start(&mut replay);
    assert_eq!(live.session_update_noop(&request), None);
    let raw = event(
        &live,
        "message",
        "message",
        json!({
            "role":"tool", "tool_call_id":"update", "text":"{\"unchanged\":true}",
            "session_update_noop":{"request":request,"proposal":proposal}
        }),
    );
    live.apply(&raw).unwrap();
    let mut encoded = serde_json::to_vec(&raw).unwrap();
    encoded.push(b'\n');
    replay.apply_line(&raw, &encoded.into()).unwrap();
    assert_eq!(live.session_update_noop(&request), Some(proposal.as_str()));
    assert_eq!(
        replay.session_update_noop(&request),
        Some(proposal.as_str())
    );
    assert_eq!(live.view.meta.title_revision, 0);
    assert_eq!(replay.view.meta.description_revision, 0);
}

#[test]
fn project_association_projects_without_rewriting_header_and_rejects_identity_reuse() {
    let mut s = state();
    let original = s.session.clone();
    let change =
        json!({"request_id":"b".repeat(32),"expected_revision":0,"project_id":"c".repeat(32)});
    apply(
        &mut s,
        "project.association",
        "project_association",
        change.clone(),
    );
    assert_eq!(s.session, original);
    assert_eq!(s.view.session.project_id, None);
    assert_eq!(s.view.effective_project_id(), Some("c".repeat(32).as_str()));
    assert_eq!(s.view.project_revision, 1);
    let before = s.clone();
    let mut duplicate = change.clone();
    duplicate["expected_revision"] = json!(1);
    assert!(
        s.apply(&event(
            &s,
            "project.association",
            "project_association",
            duplicate
        ))
        .is_err()
    );
    assert_eq!(s, before);
    for bad in ["", "not-an-id", "DCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC"] {
        let mut invalid = change.clone();
        invalid["project_id"] = json!(bad);
        invalid["expected_revision"] = json!(1);
        assert!(
            s.apply(&event(
                &s,
                "project.association",
                "project_association",
                invalid
            ))
            .is_err()
        );
        assert_eq!(s, before);
    }
}

#[test]
fn project_association_rejects_stale_revision() {
    let mut s = state();
    let invalid = event(
        &s,
        "project.association",
        "project_association",
        json!({"request_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","expected_revision":1,"project_id":"bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"}),
    );
    let before = s.clone();
    assert!(s.apply(&invalid).is_err());
    assert_eq!(s, before);
}

#[test]
fn compaction_started_admits_explicit_zero_usage_without_changing_history() {
    let mut s = state();
    start(&mut s);
    let before = s.messages();
    let started = json!({"turn":"turn","started":"2026-10-23T12:00:00Z","attempt":1,"phase":"started","timeout_ms":300_000,"call":{"start":"2026-10-23T12:00:00Z","duration_ms":0,"usage":{"input_tokens":0,"output_tokens":0}}});
    apply(
        &mut s,
        "compact.attempt",
        "compact_attempt",
        started.clone(),
    );
    let mut finished = started;
    finished["phase"] = json!("finished");
    finished["call"]["duration_ms"] = json!(100);
    finished["call"]["usage"] = json!({"input_tokens":200,"output_tokens":10});
    apply(&mut s, "compact.attempt", "compact_attempt", finished);
    assert_eq!(s.messages(), before);
    assert_eq!(s.turn.as_deref(), Some("turn"));
    assert_eq!(s.view.usage, crate::Usage::default());
}

#[test]
fn compaction_started_rejects_nonzero_or_malformed_usage_without_advancing() {
    let mut s = state();
    start(&mut s);
    for usage in [
        json!({"input_tokens":1}),
        json!({"output_tokens":-1}),
        json!({"cost_usd":0.1}),
        json!({"input_tokens":"0"}),
        json!({"unknown":0}),
        json!([]),
    ] {
        let raw = event(
            &s,
            "compact.attempt",
            "compact_attempt",
            json!({"turn":"turn","started":"2026-10-23T12:00:00Z","attempt":1,"phase":"started","timeout_ms":300_000,"call":{"start":"2026-10-23T12:00:00Z","duration_ms":0,"usage":usage}}),
        );
        let before = s.clone();
        assert!(s.apply(&raw).is_err());
        assert_eq!(s, before);
    }
}

#[test]
fn a_delegation_result_is_retained_clipped_for_the_model() {
    let mut s = state();
    let parent = "a".repeat(32);
    let report = format!("a{}", "é".repeat(5000));
    let deliver = |s: &mut AuthoritativeState, call: &str, report: &str| {
        let child = crate::child_id(&parent, call);
        apply(
            s,
            "delegation",
            "delegation",
            json!({"action":"start","child":child,"call":call,"task":"work","permissions":"ask","status":"starting"}),
        );
        apply(
            s,
            "delegation",
            "delegation",
            json!({"action":"update","child":child,"status":"done","text":report}),
        );
        let delivery = format!("Subagent {child} on this machine (done):\n{report}");
        if s.turn.is_none() {
            start(s);
        }
        apply(
            s,
            "message",
            "message",
            json!({"role":"user","delegation":child,"text":delivery}),
        );
        (child, delivery)
    };
    let (long, _) = deliver(&mut s, "long", &report);
    let (_, short) = deliver(&mut s, "short", "short report");
    let read = s.messages();
    assert_eq!(
        read[0].text,
        format!(
            "Subagent {long} on this machine (done):\na{}\n\n[report clipped: 8191 of 10001 bytes delivered; the full report is the final answer of session {long}: read the rest with session_read, report true, after 8191]",
            "é".repeat(4095)
        )
    );
    // a report within the bound is read as the journal holds it.
    assert_eq!(read[1].text, short);
    // the stored result keeps the whole report.
    assert_eq!(s.view.delegations()[0].text, report);
}

#[test]
fn a_delegation_result_names_the_owned_items_its_report_skips() {
    let mut s = state();
    let parent = "a".repeat(32);
    start(&mut s);
    // the model's copy of a delivery of `report`, from a child that owns
    // `owns`, and the delivery the journal holds.
    let mut read = |call: &str, owns: Value, report: &str| {
        let child = crate::child_id(&parent, call);
        let mut intent = json!({"action":"start","child":child,"call":call,"task":"work","permissions":"ask","status":"starting"});
        if !owns.is_null() {
            intent["owns"] = owns;
        }
        apply(&mut s, "delegation", "delegation", intent);
        apply(
            &mut s,
            "delegation",
            "delegation",
            json!({"action":"update","child":child,"status":"done","text":report}),
        );
        let delivery = format!("Subagent {child} on this machine (done):\n{report}");
        apply(
            &mut s,
            "message",
            "message",
            json!({"role":"user","delegation":child,"text":delivery}),
        );
        (s.messages().last().unwrap().text.clone(), delivery)
    };
    let owns = json!(["question A", "question B"]);
    let covered = "question A: done, it holds\nquestion B: partial, one case left";
    let (model, delivery) = read("covered", owns.clone(), covered);
    assert_eq!(model, delivery);
    let (model, delivery) = read("skipped", owns.clone(), "question B: done");
    assert_eq!(
        model,
        format!("{delivery}\n\n[owned items the report does not mention: \"question A\"]")
    );
    // the check is an exact match on the item's text.
    let (model, delivery) = read("unlike", owns, "Question a: done\nquestion: done");
    assert_eq!(
        model,
        format!(
            "{delivery}\n\n[owned items the report does not mention: \"question A\", \"question B\"]"
        )
    );
    // a child that owns nothing is read as before.
    let (model, delivery) = read("unscoped", Value::Null, "anything");
    assert_eq!(model, delivery);
    // the line follows a clipped report too, and the stored state keeps
    // the items it was started with.
    let long = format!("question A: done\n{}", "x".repeat(9000));
    let (model, _) = read("long", json!(["question A", "question C"]), &long);
    assert!(
        model.ends_with("after 8192]\n\n[owned items the report does not mention: \"question C\"]"),
        "{model}"
    );
    let owned = &s.view.delegations().last().unwrap().owns;
    assert_eq!(owned, &["question A", "question C"]);
}

#[test]
fn model_history_retains_phase_and_opaque_replay() {
    let mut s = state();
    start(&mut s);
    let message = json!({"role":"assistant","phase":"commentary","text":"working","replay":{
        "provider":"codex-output","model":"m","items":[{"type":"reasoning","encrypted_content":"opaque","future":42}]},
        "tool_calls":[{"id":"call","name":"read","arguments":{"path":"/work/file"}}]});
    apply(&mut s, "message", "message", message.clone());
    assert_eq!(serde_json::to_value(&s.messages()[0]).unwrap(), message);
    assert_eq!(s.open_calls().len(), 1);
    apply(
        &mut s,
        "message",
        "message",
        json!({"role":"tool","tool_call_id":"call","text":"result","failed":true}),
    );
    assert_eq!(s.open_calls(), [] as [model::ToolCall; 0]);
    assert_eq!(s.message_records[1].value()["failed"], true);
}

#[test]
fn rejected_input_delivery_preserves_queue_and_full_history() {
    let mut s = state();
    apply(
        &mut s,
        "input",
        "input",
        json!({"id":"in","text":"hi","mode":"queue","client":"c"}),
    );
    start(&mut s);
    let before = s.clone();
    let invalid = event(
        &s,
        "message",
        "message",
        json!({"role":"user","text":"bad","input":"unknown"}),
    );
    assert!(s.apply(&invalid).is_err());
    assert_eq!(s.last_seq, before.last_seq);
    assert_eq!(s.queue(), before.queue());
    assert_eq!(s.messages(), before.messages());
    assert!(s.seen("in"));
    apply(
        &mut s,
        "message",
        "message",
        json!({"role":"user","text":"hi","input":"in"}),
    );
    assert_eq!(s.queue(), [] as [Input; 0]);
}

#[test]
fn delivered_attachment_lookup_survives_a_long_suffix_and_compaction() {
    const SUFFIX: usize = 1024;
    let early = "a".repeat(64);
    let repeated = "b".repeat(64);
    let undelivered = "c".repeat(64);
    let mut original = AuthoritativeState::default();
    let mut replay = AuthoritativeState::default();
    let mut append = |kind, key, body| {
        let raw = event(&original, kind, key, body);
        let line = Bytes::from(serde_json::to_vec(&raw).unwrap());
        original.apply_line(&raw, &line).unwrap();
        replay
            .apply_text(std::str::from_utf8(&line).unwrap(), &line)
            .unwrap();
    };
    append("session", "session", json!({"id":"s","cwd":"/work"}));
    append("turn.start", "turn_start", json!({"id":"t"}));
    for (id, attachments) in [
        (
            "first",
            json!([
                {"ref":early,"mime":"image/gif"},
                {"ref":repeated,"mime":"image/jpeg"}
            ]),
        ),
        (
            "second",
            json!([
                {"ref":repeated,"mime":"image/png"},
                {"ref":repeated,"mime":"image/gif"}
            ]),
        ),
    ] {
        append(
            "input",
            "input",
            json!({"id":id,"mode":"queue","text":id,"attachments":attachments}),
        );
        append(
            "message",
            "message",
            json!({"role":"user","input":id,"text":id,"attachments":attachments}),
        );
    }
    append(
        "input",
        "input",
        json!({"id":"waiting","mode":"queue","text":"waiting",
        "attachments":[{"ref":undelivered,"mime":"image/png"}]}),
    );
    for i in 0..SUFFIX {
        append(
            "message",
            "message",
            json!({"role":"assistant","text":format!("reply {i}")}),
        );
    }
    append(
        "compact",
        "compact",
        json!({"start":SUFFIX + 2,"summary":"earlier"}),
    );

    for state in [&original, &replay] {
        assert_eq!(state.delivered_attachment_mime(&early), Some("image/gif"));
        assert_eq!(
            state.delivered_attachment_mime(&repeated),
            Some("image/png")
        );
        assert_eq!(state.delivered_attachment_mime(&undelivered), None);
        assert!(
            state.message_records()[..2]
                .iter()
                .all(MessageRecord::has_human_attachments)
        );
        assert!(
            !state.message_records()[2..]
                .iter()
                .any(MessageRecord::has_human_attachments)
        );
    }
}

#[test]
fn a_compaction_request_clears_a_pause_and_retires_by_discard() {
    let mut s = state();
    start(&mut s);
    apply(
        &mut s,
        "turn.end",
        "turn_end",
        json!({"id":"turn","status":"error","error":"compaction failed","reason":"compaction"}),
    );
    assert!(s.view.compaction_paused.is_some());
    for malformed in [
        json!({"id":"a","mode":"steer","compact":true}),
        json!({"id":"b","mode":"queue","text":"hi","compact":true}),
        json!({"id":"c","mode":"queue","resume":"turn","compact":true}),
    ] {
        assert!(s.apply(&event(&s, "input", "input", malformed)).is_err());
    }
    apply(
        &mut s,
        "input",
        "input",
        json!({"id":"in","mode":"queue","compact":true}),
    );
    assert!(s.view.compaction_paused.is_none());
    assert!(s.queue()[0].compact);
    apply(&mut s, "turn.start", "turn_start", json!({"id":"next"}));
    apply(
        &mut s,
        "discard",
        "discard",
        json!({"input":"in","reason":"compaction requested"}),
    );
    assert_eq!(s.queue(), [] as [Input; 0]);
    assert_eq!(s.messages(), [] as [model::Message; 0]);
}

#[test]
fn a_missing_credential_end_closes_the_turn_without_a_pause() {
    let mut s = state();
    start(&mut s);
    apply(
        &mut s,
        "turn.end",
        "turn_end",
        json!({"id":"turn","status":"error","error":"no key","reason":"credentials","connection":"local"}),
    );
    assert!(s.view.turn.is_none());
    // only a failed compaction waits for a resume: the next input runs.
    assert!(s.view.compaction_paused.is_none());
}

#[test]
fn unknown_future_events_advance_but_live_pings_do_not() {
    let mut s = state();
    let raw = event(
        &s,
        "future.extension",
        "future",
        json!({"opaque":[true,{"unknown":"field"}]}),
    );
    s.apply(&raw).unwrap();
    assert_eq!(s.last_seq, 2);
    let live = json!({"seq":0,"type":"ping","time":"2026-10-23T12:00:00Z"});
    assert!(s.apply(&live).is_err());
    assert_eq!(s.last_seq, 2);
}

#[test]
fn strict_memory_and_voice_reject_viewer_tolerated_corruption() {
    let mut s = state();
    for (kind, key, p) in [
        ("memory", "memory", json!({"id":12,"level":"session"})),
        (
            "voice",
            "voice",
            json!({"action":"utterance","role":"assistant","text":17}),
        ),
        (
            "voice",
            "voice",
            json!({"action":"utterance","role":"system","text":"bad"}),
        ),
    ] {
        let raw = event(&s, kind, key, p);
        assert!(s.apply(&raw).is_err());
        assert_eq!(s.last_seq, 1);
    }
    apply(
        &mut s,
        "memory",
        "memory",
        json!({"id":"f","level":"session","scope":"a".repeat(32),"text":"fact","change":"add"}),
    );
    assert_eq!(s.session_facts().len(), 1);
    apply(
        &mut s,
        "memory",
        "memory",
        json!({"id":"f","level":"project","scope":"repo","text":"fact","change":"move"}),
    );
    assert_eq!(s.session_facts(), [] as [Value; 0]);
    assert_eq!(s.memory["f"]["forgotten"], true);
}

#[test]
fn repeated_skills_share_only_exact_messages_within_the_selected_history() {
    let line = |text: &str| {
        let line = format!(r#"{{"message":{{"skill":"a","role":"user","text":"{text}"}}}}"#);
        MessageRecord(Retained::Line(Bytes::from(line)), None, false)
    };
    let mut records = vec![
        line("apple"),
        line(r"\u0061pple"),
        line("other"),
        line("apple"),
        line("apple"),
    ];
    let mut matches = SkillMatches::default();
    let mut project = |records: &[MessageRecord], start: usize| {
        let conversation = Conversation {
            prefix: vec![model::Message::default()],
            records: records[start..].to_vec(),
        };
        let groups = [(Arc::from("a"), (0..records.len() - start).collect())];
        let direct = conversation.clone().decode();
        let (mut shared, kept, changed) = matches.decode(
            conversation,
            &mut DecodedMessages::default(),
            start,
            &groups,
        );
        assert_eq!(kept, 0);
        assert_eq!(direct, shared);
        shared.remove(0);
        let expected = shared
            .windows(2)
            .enumerate()
            .filter_map(|(i, pair)| (pair[0].text != pair[1].text).then_some(i + 1))
            .collect::<Vec<_>>();
        assert_eq!(changed, expected);
        shared
    };
    let first = project(&records, 0);
    let later = project(&records, 0);
    assert!(!Arc::ptr_eq(&first[0], &later[0]));
    assert!(Arc::ptr_eq(&later[0], &later[1]));
    assert!(!Arc::ptr_eq(&later[1], &later[2]));
    assert!(!Arc::ptr_eq(&later[1], &later[3]));
    assert!(Arc::ptr_eq(&later[3], &later[4]));
    let cut = project(&records, 1);
    assert_eq!(cut[0].text, "apple");
    assert!(Arc::ptr_eq(&cut[2], &cut[3]));
    let old = records.clone();
    records[0].make_mut()["text"] = json!("pear");
    records[4].make_mut()["phase"] = json!("commentary");
    let changed = project(&records, 0);
    assert!(!Arc::ptr_eq(&changed[0], &changed[1]));
    assert!(!Arc::ptr_eq(&changed[3], &changed[4]));
    project(&old, 0);
    let mut updated = old;
    updated[1].1 = Some(model::ReasoningEffort::High);
    updated[3].1 = Some(model::ReasoningEffort::Low);
    project(&updated, 0);
}

#[test]
fn skill_matches_do_not_pin_synthetic_values_or_decoded_bodies() {
    let mut matches = SkillMatches::default();
    let build = || MessageRecord::from(json!({"role":"user","skill":"a","text":"x".repeat(8192)}));
    let record = build();
    let Retained::Message(value) = &record.0 else {
        unreachable!();
    };
    let value = Arc::downgrade(value);
    let conversation = Conversation {
        prefix: vec![],
        records: vec![record, build()],
    };
    let (messages, _, changed) = matches.decode(
        conversation,
        &mut DecodedMessages::default(),
        0,
        &[(Arc::from("a"), vec![0, 1])],
    );
    assert_eq!(changed, [] as [usize; 0]);
    let body = Arc::downgrade(&messages[0]);
    drop(messages);
    assert!(body.upgrade().is_none());
    assert!(value.upgrade().is_none());
}

#[test]
fn reused_decodes_match_fresh_ones() {
    fn kept(s: &mut AuthoritativeState, kind: &str, key: &str, p: Value) {
        let raw = event(s, kind, key, p);
        let mut line = serde_json::to_vec(&raw).unwrap();
        line.push(b'\n');
        s.apply_line(&raw, &Bytes::from(line)).unwrap();
    }
    fn check(s: &AuthoritativeState, decoded: &mut DecodedMessages) {
        let target = ReplayTarget::Native {
            provider: "codex",
            model: "m",
        };
        let fresh = s.conversation_records(target).decode();
        let reused = s.conversation_records(target).decode_reusing(decoded);
        let values = |messages: Vec<Arc<model::Message>>| {
            messages.iter().map(|m| json!(**m)).collect::<Vec<_>>()
        };
        assert_eq!(values(fresh), values(reused));
    }
    let mut s = state();
    start(&mut s);
    let mut decoded = DecodedMessages::default();
    for n in 0..4 {
        let message = json!({"role":"assistant","text":format!("message {n}"),
            "tool_calls":[{"id":format!("call {n}"),"name":"read","arguments":{"path":"/work"}}]});
        kept(&mut s, "message", "message", message);
        kept(
            &mut s,
            "message",
            "message",
            json!({"role":"tool","tool_call_id":format!("call {n}"),"text":"result"}),
        );
        check(&s, &mut decoded);
    }
    assert_eq!(decoded.messages.len(), 8);
    let reused = |decoded: &DecodedMessages, before: &[Arc<model::Message>]| {
        decoded
            .messages
            .iter()
            .zip(before)
            .take_while(|(now, then)| Arc::ptr_eq(now, then))
            .count()
    };
    // a changed record, and those after it, decode again once.
    s.message_records[3].make_mut()["text"] = json!("changed");
    let before = decoded.messages.clone();
    check(&s, &mut decoded);
    assert_eq!(reused(&decoded, &before), 3);
    let before = decoded.messages.clone();
    check(&s, &mut decoded);
    assert_eq!(reused(&decoded, &before), 8);
    // so does a synthetic record and the records after it.
    kept(
        &mut s,
        "turn.end",
        "turn_end",
        json!({"id":"turn","status":"done"}),
    );
    kept(
        &mut s,
        "file.edit",
        "file_edit",
        json!({"client":"human","edit":{"path":"/work/a.rs","added":1,"removed":0,"before_hash":"a".repeat(16),"after_hash":"b".repeat(16)}}),
    );
    assert!(s.message_records[8].line().is_none());
    start(&mut s);
    kept(
        &mut s,
        "message",
        "message",
        json!({"role":"assistant","text":"after the edit"}),
    );
    let before = decoded.messages.clone();
    check(&s, &mut decoded);
    assert_eq!(reused(&decoded, &before), 8);
    let before = decoded.messages.clone();
    check(&s, &mut decoded);
    assert_eq!(reused(&decoded, &before), 10);
    // a compaction moves the first record sent.
    kept(
        &mut s,
        "compact",
        "compact",
        json!({"start":4,"summary":"earlier"}),
    );
    check(&s, &mut decoded);
    assert_eq!(decoded.messages.len(), 6);
    // records applied again from other lines decode again.
    let mut reloaded = state();
    start(&mut reloaded);
    for record in &s.message_records[..2] {
        kept(
            &mut reloaded,
            "message",
            "message",
            record.value().into_owned(),
        );
    }
    check(&reloaded, &mut decoded);
    assert_eq!(decoded.messages.len(), 2);
}

/// A state folded from journal lines it keeps, checking its message
/// indices against a scan after each event.
struct Lined {
    s: AuthoritativeState,
    lines: Vec<Bytes>,
}
impl Lined {
    fn kept(&mut self, kind: &str, key: &str, p: Value) {
        let raw = event(&self.s, kind, key, p);
        let mut line = serde_json::to_vec(&raw).unwrap();
        line.push(b'\n');
        let line = Bytes::from(line);
        self.s.apply_line(&raw, &line).unwrap();
        self.lines.push(line);
        check_indices(&self.s);
    }
    fn begin(&mut self, input: &str) {
        self.kept(
            "input",
            "input",
            json!({"id":input,"text":input,"mode":"queue"}),
        );
        self.kept("turn.start", "turn_start", json!({"id":"turn"}));
    }
    fn user(&mut self, text: &str, extra: Value) {
        let mut message = json!({"role":"user","text":text});
        let Value::Object(extra) = extra else {
            panic!("extra fields are an object");
        };
        message.as_object_mut().unwrap().extend(extra);
        self.kept("message", "message", message);
    }
}
fn check_indices(s: &AuthoritativeState) {
    let values: Vec<_> = s.message_records.iter().map(|r| r.value()).collect();
    let latest = |f: &dyn Fn(&Value) -> bool| values.iter().rposition(|v| f(v));
    for end in 0..=values.len() {
        assert_eq!(
            s.last_input_in(0..end),
            values[..end]
                .iter()
                .rposition(|v| !text(v, "input").is_empty())
        );
        assert_eq!(s.last_input_in(end..end), None);
    }
    assert_eq!(s.last_planning, latest(&|v| v["planning"] == true));
    let memory: Vec<_> = (0..values.len())
        .filter(|i| {
            let v = &values[*i];
            v["memory"]["facts"].is_array()
                || v["facts"]["memory"]["facts"].is_array()
                || v["memory"]["forgotten"].is_array()
        })
        .collect();
    assert_eq!(s.memory_records, memory);
    for start in 0..=values.len() {
        let planning = values[start..]
            .iter()
            .rev()
            .find(|v| v["planning"] == true)
            .map(|v| (**v).clone());
        assert_eq!(
            s.last_planning(start).map(|r| r.value().into_owned()),
            planning
        );
        let memory: Vec<_> = memory[memory.partition_point(|i| *i < start)..]
            .iter()
            .map(|i| (*values[*i]).clone())
            .collect();
        let indexed: Vec<_> = s
            .memory_records(start)
            .map(|r| r.value().into_owned())
            .collect();
        assert_eq!(indexed, memory);
    }
}

#[test]
fn message_indices_match_a_scan_of_the_records() {
    let mut j = Lined {
        s: state(),
        lines: Vec::new(),
    };
    check_indices(&j.s);
    j.begin("i1");
    j.user("i1", json!({"input":"i1"}));
    j.user("plan", json!({"planning":true}));
    j.user(
        "recall",
        json!({"memory":{"facts":[{"id":"f","level":"project","text":"x"}],"forgotten":[]}}),
    );
    j.kept(
        "message",
        "message",
        json!({"role":"assistant","text":"diagram"}),
    );
    // a repair request adds a synthetic record; its outcome edits it.
    let target = format!("{:x}", Sha256::digest(b"diagram"));
    let repair = json!({"turn":"turn","target":target,"message_seq":j.s.last_seq,"block":1,"language":"svg","attempt":1,"status":"requested"});
    j.kept("diagram.repair", "diagram_repair", repair.clone());
    j.kept(
        "message",
        "message",
        json!({"role":"assistant","text":"fixed"}),
    );
    let mut done = repair;
    done["status"] = json!("corrected");
    done["replacement_seq"] = json!(j.s.last_seq);
    j.kept("diagram.repair", "diagram_repair", done);
    j.kept("turn.end", "turn_end", json!({"id":"turn","status":"done"}));
    j.kept(
        "file.edit",
        "file_edit",
        json!({"client":"human","edit":{"path":"/work/a.rs","added":1,"removed":0,"before_hash":"a".repeat(16),"after_hash":"b".repeat(16)}}),
    );
    j.kept("compact", "compact", json!({"start":3,"summary":"earlier"}));
    j.begin("i2");
    j.user("i2", json!({"input":"i2"}));
    j.kept(
        "message",
        "message",
        json!({"role":"assistant","tool_calls":[{"id":"c","name":"memory","arguments":{}}]}),
    );
    j.kept(
        "message",
        "message",
        json!({"role":"tool","tool_call_id":"c","text":"ok","facts":{"memory":{"action":"save","facts":[]}}}),
    );
    j.user("forget", json!({"memory":{"forgotten":["f"]}}));
    j.user("plan off", json!({"planning":true}));
    let s = &j.s;
    assert_eq!(
        (
            s.input_records.last().copied(),
            s.last_planning,
            s.memory_records.len()
        ),
        (Some(7), Some(11), 3)
    );
    // a reload folds the same lines into the same indices.
    let mut folded = state();
    for line in &j.lines {
        let raw: Value = serde_json::from_slice(line).unwrap();
        folded.apply_line(&raw, line).unwrap();
    }
    check_indices(&folded);
    assert_eq!(
        (
            &folded.input_records,
            folded.last_planning,
            &folded.memory_records
        ),
        (&s.input_records, s.last_planning, &s.memory_records)
    );
}

#[test]
fn skill_lookup_matches_the_latest_record_in_value_and_text_folds() {
    let mut values = state();
    let mut lines = values.clone();
    start(&mut values);
    start(&mut lines);
    let draft = r#"/skills/"l'idée"/SKILL.md"#;
    let review = "/skills/review/SKILL.md";
    for (kind, payload, body, fast_message) in [
        (
            "message",
            "message",
            json!({"role":"user","text":"first draft","skill":draft}),
            true,
        ),
        (
            "message",
            "message",
            json!({"role":"user","text":"review","skill":review}),
            true,
        ),
        (
            "compact",
            "compact",
            json!({"start":2,"summary":"earlier"}),
            false,
        ),
        (
            "message",
            "message",
            json!({"role":"assistant","text":"latest draft","skill":draft,"legacy_marker":true}),
            false,
        ),
        (
            "message",
            "message",
            json!({"role":"user","text":"empty skill","skill":""}),
            true,
        ),
    ] {
        let raw = event(&values, kind, payload, body);
        let line = Bytes::from(serde_json::to_vec(&raw).unwrap());
        let text_line = std::str::from_utf8(&line).unwrap();
        assert_eq!(super::message::decode(text_line).is_some(), fast_message);
        values.apply(&raw).unwrap();
        lines.apply_text(text_line, &line).unwrap();
        if kind == "compact" {
            assert!(values.last_skill(draft, 2).is_none());
            assert!(lines.last_skill(draft, 2).is_none());
        }
    }
    assert_eq!(
        values.conversation("codex", "m"),
        lines.conversation("codex", "m")
    );
    assert_eq!(values.skill_records.len(), 2);
    assert_eq!(values.skill_records, lines.skill_records);
    for state in [&values, &lines] {
        for start in 0..=state.message_records.len() {
            let expected: Vec<usize> = state.message_records[start..]
                .iter()
                .enumerate()
                .filter(|(_, record)| text(&record.value(), "skill") == draft)
                .map(|(i, _)| i)
                .collect();
            let groups = state.repeated_skills(start);
            if expected.len() > 1 {
                assert_eq!(groups, [(Arc::from(draft), expected)]);
            } else {
                assert_eq!(groups, []);
            }
            for path in [draft, review, "/missing/SKILL.md"] {
                let expected = state.message_records[start..]
                    .iter()
                    .rev()
                    .find(|record| text(&record.value(), "skill") == path);
                assert_eq!(state.last_skill(path, start), expected);
            }
        }
    }
    let last_draft = *lines.skill_records[draft].last().unwrap();
    lines.message_records[last_draft].make_mut()["text"] = json!("amended body");
    assert_eq!(
        text(&lines.last_skill(draft, 2).unwrap().value(), "text"),
        "amended body"
    );
}

#[test]
fn native_checkpoint_falls_back_to_original_history_after_model_switch() {
    let mut s = state();
    start(&mut s);
    for text in ["original", "retained"] {
        apply(
            &mut s,
            "message",
            "message",
            json!({"role":"assistant","text":text}),
        );
    }
    apply(
        &mut s,
        "compact",
        "compact",
        json!({"start":1,"replay":{"provider":"codex","model":"m","items":[{"type":"compaction","encrypted_content":"opaque"}]}}),
    );
    let compatible = s.conversation("codex", "m");
    assert!(compatible[0].replay.is_some());
    assert_eq!(compatible[1].text, "retained");
    let switched = s.conversation("chat", "other");
    assert_eq!(switched[0].text, "original");
    assert_eq!(switched.len(), 2);
    let bad = event(
        &s,
        "compact",
        "compact",
        json!({"start":0,"summary":"bad","replay":{"provider":"codex","model":"m","items":[]}}),
    );
    assert!(s.apply(&bad).is_err());
    assert_eq!(number(&s.compact, "start"), 1);
}

#[test]
fn pod_mounts_and_variables_are_checked() {
    let id = "a".repeat(32);
    let volume = "b".repeat(32);
    let header = |extra: Value| {
        let mut pod = json!({"provider":"kubernetes","pool":"kind-ev","context":"kind-ev","namespace":"ev","name":format!("ev-{id}"),
            "image":"rust:1","cpu":"2","memory":"4Gi","disk":"20Gi"});
        for (key, value) in extra.as_object().unwrap() {
            pod[key] = value.clone();
        }
        json!({"id":id,"cwd":format!("/state/volumes/live/{volume}/data"),
            "volume":{"handle":volume,"request_hash":"c".repeat(64),"inputs":[]},
            "pod":pod})
    };
    let mut s = AuthoritativeState::default();
    apply(
        &mut s,
        "session",
        "session",
        header(
            json!({"mounts":{"/usr/local/cargo/registry":"cargo-registry"},
            "env":{"CARGO_TARGET_DIR":"/cache/target"},
            "spec":{"runtimeClassName":"gvisor"}}),
        ),
    );
    // a restart needs a ready pod; afterwards it records the new UID.
    let restart =
        |s: &AuthoritativeState| event(s, "pod.restart", "pod_restart", json!({"uid":"u2"}));
    assert!(s.clone().apply(&restart(&s)).is_err());
    let path = format!("/state/volumes/live/{volume}/data");
    apply(
        &mut s,
        "workspace_ready",
        "workspace_ready",
        json!({"id":id,"path":path,"pod_uid":"u1"}),
    );
    apply(&mut s, "pod.restart", "pod_restart", json!({"uid":"u2"}));
    assert!(
        s.clone()
            .apply(&event(&s, "pod.restart", "pod_restart", json!({"uid":""})))
            .is_err()
    );
    apply(&mut s, "close", "close", json!({}));
    assert!(s.clone().apply(&restart(&s)).is_err());
    for bad in [
        json!({"mounts":{"relative":"cache"}}),
        json!({"mounts":{"/cache/../etc":"cache"}}),
        json!({"mounts":{"/cache":"Not_A_Label"}}),
        json!({"mounts":{"/ev":"cache"}}),
        json!({"mounts":{"/state":"cache"}}),
        json!({"mounts":["/cache"]}),
        json!({"env":{"1BAD":"x"}}),
        json!({"env":{"GOOD":"line\nbreak"}}),
        json!({"env":{"GOOD":7}}),
        json!({"spec":{"hostNetwork":true}}),
        json!({"spec":["runtimeClassName"]}),
        // a Kubernetes pod needs its namespace; a container has none.
        json!({"namespace":""}),
        json!({"provider":"docker"}),
        json!({"provider":"docker","namespace":"","spec":{"runtimeClassName":"gvisor"}}),
        // every pod names its provider.
        json!({"provider":""}),
        json!({"provider":"podman","namespace":""}),
    ] {
        let mut s = AuthoritativeState::default();
        assert!(
            s.apply(&event(&s, "session", "session", header(bad.clone())))
                .is_err(),
            "{bad}"
        );
    }
}

#[test]
fn only_an_ssh_pod_keeps_its_workspace_under_a_home_of_its_own() {
    let id = "a".repeat(32);
    let volume = "b".repeat(32);
    let cwd = format!("/state/volumes/live/{volume}/data");
    let header = |extra: Value| {
        let mut pod = json!({"provider":"kubernetes","pool":"kind-ev","context":"kind-ev","namespace":"ev","name":format!("ev-{id}"),
            "image":"rust:1","cpu":"2","memory":"4Gi","disk":"20Gi"});
        for (key, value) in extra.as_object().unwrap() {
            pod[key] = value.clone();
        }
        json!({"id":id,"cwd":cwd,
            "volume":{"handle":volume,"request_hash":"c".repeat(64),"inputs":[]},
            "pod":pod})
    };
    let ssh = |extra: Value| {
        let mut pod = json!({"provider":"ssh","namespace":"",
            "workspace":"/home/dev/.ev/s1/work"});
        for (key, value) in extra.as_object().unwrap() {
            pod[key] = value.clone();
        }
        header(pod)
    };
    // a pod without one records no workspace, byte for byte.
    let plain = header(json!({}));
    let pod: crate::event::SessionPod = serde_json::from_value(plain["pod"].clone()).unwrap();
    assert_eq!(pod.workspace(&cwd), cwd);
    assert_eq!(
        serde_json::to_string(&pod).unwrap(),
        format!(
            r#"{{"provider":"kubernetes","pool":"kind-ev","context":"kind-ev","namespace":"ev","name":"ev-{id}","image":"rust:1","cpu":"2","memory":"4Gi","disk":"20Gi"}}"#
        )
    );

    let own = ssh(json!({"env":{"A":"b"}}));
    let mut s = AuthoritativeState::default();
    apply(&mut s, "session", "session", own.clone());
    let pod: crate::event::SessionPod = serde_json::from_value(own["pod"].clone()).unwrap();
    assert_eq!(pod.workspace(&cwd), "/home/dev/.ev/s1/work");
    assert_eq!(serde_json::to_value(&pod).unwrap(), own["pod"]);
    // readiness still names the session's volume.
    apply(
        &mut s,
        "workspace_ready",
        "workspace_ready",
        json!({"id":id,"path":cwd,"pod_uid":"u1"}),
    );
    // a typed pod refuses null for a string, so the authority does.
    let error = check_pod(&header(json!({"workspace":null}))).unwrap_err();
    assert!(
        error.contains("only an SSH pod keeps a workspace"),
        "{error}"
    );
    let long = format!("/{}/work", "a".repeat(1020));
    for bad in [
        // kubectl and docker keep the workspace at the volume's path.
        header(json!({"workspace":"/home/dev/.ev/s1/work"})),
        header(json!({"provider":"docker","namespace":"",
            "workspace":"/home/dev/.ev/s1/work"})),
        header(json!({"workspace":7})),
        // an SSH pod needs one, and has no namespace, spec, or mounts.
        ssh(json!({"workspace":""})),
        ssh(json!({"workspace":null})),
        ssh(json!({"namespace":"ev"})),
        ssh(json!({"spec":{"runtimeClassName":"gvisor"}})),
        ssh(json!({"mounts":{"/cache":"cargo"}})),
        ssh(json!({"workspace":"relative/work"})),
        ssh(json!({"workspace":"/"})),
        ssh(json!({"workspace":"/work"})),
        ssh(json!({"workspace":"/home/dev"})),
        ssh(json!({"workspace":"/home/dev/"})),
        ssh(json!({"workspace":"/home/dev/work/"})),
        ssh(json!({"workspace":"/home/../etc/work"})),
        ssh(json!({"workspace":"/home/./dev/work"})),
        ssh(json!({"workspace":"/home//dev/work"})),
        ssh(json!({"workspace":"/home/a b/work"})),
        ssh(json!({"workspace":"/home/$(id)/work"})),
        ssh(json!({"workspace":long})),
        ssh(json!({"workspace":7})),
    ] {
        let mut s = AuthoritativeState::default();
        assert!(
            s.apply(&event(&s, "session", "session", bad.clone()))
                .is_err(),
            "{bad}"
        );
    }
}

#[test]
fn a_pods_maps_are_objects_when_present_as_typed_pods_read_them() {
    let id = "a".repeat(32);
    let volume = "b".repeat(32);
    let header = |key: &str, value: Value| {
        let mut pod = json!({"provider":"kubernetes","pool":"kind-ev","context":"kind-ev","namespace":"ev","name":format!("ev-{id}"),
            "image":"rust:1","cpu":"2","memory":"4Gi","disk":"20Gi"});
        pod[key] = value;
        json!({"id":id,"cwd":format!("/state/volumes/live/{volume}/data"),
            "volume":{"handle":volume,"request_hash":"c".repeat(64),"inputs":[]},
            "pod":pod})
    };
    for (key, expected) in [
        ("mounts", "a pod mounts claims"),
        ("env", "a pod's environment maps"),
        ("spec", "a pod's spec may only set"),
    ] {
        assert!(check_pod(&header(key, json!({}))).is_ok(), "{key}");
        for bad in [json!(null), json!([]), json!("x")] {
            let error = check_pod(&header(key, bad.clone())).unwrap_err();
            assert!(error.contains(expected), "{key}={bad}: {error}");
            let typed = serde_json::from_value::<crate::event::SessionPod>(
                header(key, bad.clone())["pod"].clone(),
            );
            assert!(typed.is_err(), "{key}={bad}");
        }
    }
}

#[test]
fn a_pod_records_its_pool() {
    let id = "a".repeat(32);
    let volume = "b".repeat(32);
    let header = |extra: Value| {
        let mut pod = json!({"provider":"kubernetes","pool":"kind-ev","context":"kind-ev","namespace":"ev","name":format!("ev-{id}"),
            "image":"rust:1","cpu":"2","memory":"4Gi","disk":"20Gi"});
        for (key, value) in extra.as_object().unwrap() {
            pod[key] = value.clone();
        }
        json!({"id":id,"cwd":format!("/state/volumes/live/{volume}/data"),
            "volume":{"handle":volume,"request_hash":"c".repeat(64),"inputs":[]},
            "pod":pod})
    };
    let plain = header(json!({}));
    let pod: crate::event::SessionPod = serde_json::from_value(plain["pod"].clone()).unwrap();
    assert_eq!(pod.pool, "kind-ev");
    assert_eq!(
        serde_json::to_string(&pod).unwrap(),
        format!(
            r#"{{"provider":"kubernetes","pool":"kind-ev","context":"kind-ev","namespace":"ev","name":"ev-{id}","image":"rust:1","cpu":"2","memory":"4Gi","disk":"20Gi"}}"#
        )
    );
    let pooled = header(json!({"pool":"gpu"}));
    let mut s = AuthoritativeState::default();
    apply(&mut s, "session", "session", pooled.clone());
    let pod: crate::event::SessionPod = serde_json::from_value(pooled["pod"].clone()).unwrap();
    assert_eq!(pod.pool, "gpu");
    assert_eq!(serde_json::to_value(&pod).unwrap(), pooled["pod"]);
    let long = "p".repeat(254);
    for bad in [
        json!({"pool":""}),
        json!({"pool":"two words"}),
        json!({"pool":"line\nbreak"}),
        json!({"pool":"os=linux"}),
        json!({"pool":"a,b"}),
        json!({"pool":long}),
    ] {
        let mut s = AuthoritativeState::default();
        let error = s
            .apply(&event(&s, "session", "session", header(bad.clone())))
            .unwrap_err();
        assert!(
            error.to_string().contains("pool is plain text"),
            "{bad}: {error}"
        );
    }
    // a typed pod refuses null for a string, so the authority's own
    // check does too, wherever a header reaches it.
    let error = check_pod(&header(json!({"pool":null}))).unwrap_err();
    assert!(error.contains("pool is plain text"), "{error}");
    // every pod records one.
    let mut missing = header(json!({}));
    missing["pod"].as_object_mut().unwrap().remove("pool");
    let error = check_pod(&missing).unwrap_err();
    assert!(error.contains("pool is plain text"), "{error}");
    for bad in [json!({"pool":7}), json!({"pool":["gpu"]})] {
        let mut s = AuthoritativeState::default();
        assert!(
            s.apply(&event(&s, "session", "session", header(bad.clone())))
                .is_err(),
            "{bad}"
        );
    }
    let mut s = AuthoritativeState::default();
    apply(
        &mut s,
        "session",
        "session",
        header(json!({"pool":"p".repeat(253)})),
    );
}

#[test]
fn docker_pods_have_no_namespace_or_spec() {
    let id = "a".repeat(32);
    let volume = "b".repeat(32);
    let mut s = AuthoritativeState::default();
    apply(
        &mut s,
        "session",
        "session",
        json!({"id":id,"cwd":format!("/state/volumes/live/{volume}/data"),
            "volume":{"handle":volume,"request_hash":"c".repeat(64),"inputs":[]},
            "pod":{"provider":"docker","pool":"colima","context":"colima","namespace":"",
                "name":format!("ev-{id}"),"image":"rust:1","cpu":"2","memory":"4Gi",
                "disk":"20Gi","mounts":{"/cache":"cargo"}}}),
    );
    assert_eq!(text(&s.session["pod"], "provider"), "docker");
    // a container's ID is its UID: 64 hexadecimal characters.
    let id = "f".repeat(64);
    apply(
        &mut s,
        "workspace_ready",
        "workspace_ready",
        json!({"id":"a".repeat(32),"path":format!("/state/volumes/live/{volume}/data"),"pod_uid":id}),
    );
    apply(
        &mut s,
        "pod.restart",
        "pod_restart",
        json!({"uid":"e".repeat(64)}),
    );
    // docker reads mounts as comma-separated keys.
    let mut header = s.session.clone();
    header["pod"]["mounts"] = json!({"/x,type=bind,source=/":"cargo"});
    let fresh = AuthoritativeState::default();
    assert!(
        fresh
            .clone()
            .apply(&event(&fresh, "session", "session", header))
            .is_err()
    );
}

#[test]
fn volume_sessions_require_current_input_fields() {
    let id = "a".repeat(32);
    let volume = "b".repeat(32);
    let cwd = format!("/state/volumes/live/{volume}/data");
    let repository = "https://example.com/app.git";
    let git = json!({"name":"api","repository":repository,"branch":"main","commit":"d".repeat(40)});
    let pull = json!({"name":"pr","repository":repository,"branch":"pull/1","commit":"e".repeat(40),
        "volume":"f".repeat(64),"pull_request":"https://github.com/example/app/pull/1"});
    let header = |input: Value| json!({"id":id,"cwd":cwd,"volume":{"handle":volume,"request_hash":"c".repeat(64),"inputs":[input]}});
    for raw in [git, pull] {
        let input: crate::VolumeInput = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(input.repository, repository);
        assert_eq!(serde_json::to_value(input).unwrap(), raw);
        let mut state = AuthoritativeState::default();
        apply(&mut state, "session", "session", header(raw.clone()));
        for field in ["endpoint", "resource"] {
            let mut obsolete = raw.clone();
            obsolete[field] = json!("obsolete");
            let mut state = AuthoritativeState::default();
            let entry = event(&state, "session", "session", header(obsolete));
            assert!(state.apply(&entry).is_err(), "accepted obsolete {field}");
        }
    }
}

#[test]
fn volume_sessions_are_fenced_until_their_volume_is_ready() {
    let id = "a".repeat(32);
    let volume = "b".repeat(32);
    let cwd = format!("/state/volumes/live/{volume}/data");
    let header = |inputs: Value| json!({"id":id,"cwd":cwd,"volume":{"handle":volume,"request_hash":"c".repeat(64),"inputs":inputs}});
    let api = json!({"name":"api","repository":"https://example.com/app.git","branch":"main","commit":"d".repeat(40)});
    let docs = json!({"name":"docs","volume":"e".repeat(64),"path":"site/docs"});
    for bad in [
        json!([api, api]),
        json!([{"name":".","volume":"e".repeat(32)}, docs]),
        json!([{"name":"a/b","volume":"e".repeat(32)}]),
        json!([{"name":"x","volume":"e".repeat(32),"path":"../up"}]),
        json!([{"name":"x","repository":"r","branch":"main","commit":"short"}]),
        json!([{"name":"x","repository":"r","branch":"main","commit":"d".repeat(40),"volume":"e".repeat(32)}]),
    ] {
        let mut s = AuthoritativeState::default();
        assert!(
            s.apply(&event(&s, "session", "session", header(bad.clone())))
                .is_err(),
            "{bad}"
        );
    }
    let mut moved = header(json!([]));
    moved["cwd"] = json!("/elsewhere");
    let mut s = AuthoritativeState::default();
    assert!(s.apply(&event(&s, "session", "session", moved)).is_err());

    let mut s = AuthoritativeState::default();
    apply(&mut s, "session", "session", header(json!([api, docs])));
    assert!(!s.runnable());
    let input = event(
        &s,
        "input",
        "input",
        json!({"id":"in","mode":"queue","text":"run"}),
    );
    assert!(s.apply(&input).is_err());
    assert!(
        s.apply(&event(
            &s,
            "workspace_base",
            "workspace_base",
            json!({"commit":"d".repeat(40)})
        ))
        .is_err()
    );
    let wrong = json!({"id":id,"path":"/other"});
    assert!(
        s.apply(&event(&s, "workspace_ready", "workspace_ready", wrong))
            .is_err()
    );
    let before_ready = s.clone();
    apply(
        &mut s,
        "workspace_ready",
        "workspace_ready",
        json!({"id":id,"path":cwd,"instructions":"found"}),
    );
    assert!(s.runnable());
    assert_eq!(s.session["instructions"], "found");
    // Optional ownership is not interpreted by either readiness fold.
    let mut replay = before_ready;
    let raw = event(
        &replay,
        "workspace_ready",
        "workspace_ready",
        json!({
            "id":id,"path":cwd,"instructions":"found","creation_ownership":[false,42]
        }),
    );
    replay.apply(&raw).unwrap();
    assert!(replay.runnable());
    assert_eq!(replay.session, s.session);
}

#[test]
fn workspace_is_fenced_until_pinned_binding_is_ready() {
    let mut s = AuthoritativeState::default();
    let id = "a".repeat(32);
    apply(
        &mut s,
        "session",
        "session",
        json!({"id":id,"cwd":"/work","workspace":{
        "id":id,"path":"/work","branch":format!("ev/task/{id}"),"alias":"p","endpoint":"e","repository":"r",
        "endpoint_hash":"b".repeat(64),"request_hash":"c".repeat(64),"base_ref":"refs/heads/main"}}),
    );
    assert!(!s.runnable());
    let input = event(
        &s,
        "input",
        "input",
        json!({"id":"in","mode":"queue","text":"run"}),
    );
    assert!(s.apply(&input).is_err());
    let ready = json!({"id":id,"path":"/work","branch":format!("ev/task/{id}"),"commit":"d".repeat(40),"instructions":"frozen"});
    assert!(
        s.apply(&event(
            &s,
            "workspace_ready",
            "workspace_ready",
            ready.clone()
        ))
        .is_err()
    );
    apply(
        &mut s,
        "workspace_base",
        "workspace_base",
        json!({"commit":"d".repeat(40)}),
    );
    let mut wrong = ready.clone();
    wrong["path"] = json!("/other");
    assert!(
        s.apply(&event(&s, "workspace_ready", "workspace_ready", wrong))
            .is_err()
    );
    apply(&mut s, "workspace_ready", "workspace_ready", ready);
    assert!(s.runnable());
    assert_eq!(s.session["instructions"], "frozen");
}

#[test]
fn diagram_repair_checks_original_hash_and_replaces_active_instruction_with_history() {
    let mut s = state();
    start(&mut s);
    apply(
        &mut s,
        "message",
        "message",
        json!({"role":"assistant","text":"diagram"}),
    );
    let seq = s.last_seq;
    let target = format!("{:x}", Sha256::digest(b"diagram"));
    let repair = json!({"turn":"turn","target":target,"message_seq":seq,"block":1,"language":"svg","attempt":1,"status":"requested"});
    let mut bad = repair.clone();
    bad["target"] = json!("f".repeat(64));
    assert!(
        s.apply(&event(&s, "diagram.repair", "diagram_repair", bad))
            .is_err()
    );
    apply(&mut s, "diagram.repair", "diagram_repair", repair.clone());
    assert!(s.messages()[1].text.starts_with("[harness diagram repair]"));
    let mut done = repair.clone();
    done["status"] = json!("corrected");
    assert!(
        s.apply(&event(&s, "diagram.repair", "diagram_repair", done.clone()))
            .is_err()
    );
    apply(
        &mut s,
        "message",
        "message",
        json!({"role":"assistant","text":"replacement"}),
    );
    done["replacement_seq"] = json!(s.last_seq);
    apply(&mut s, "diagram.repair", "diagram_repair", done);
    assert!(
        s.messages()[1]
            .text
            .starts_with("[harness diagram repair history]")
    );
}

#[test]
fn close_archive_and_delete_enforce_immutable_review_and_terminal_gate() {
    let mut s = state();
    assert!(
        s.apply(&event(&s, "archive", "archive", json!({"complete":false})))
            .is_err()
    );
    apply(
        &mut s,
        "archive.review",
        "review",
        json!({"summary":"done","labels":[" One ","one"],"time":"2026-10-23T12:00:00Z"}),
    );
    assert_eq!(s.review.as_ref().unwrap()["labels"], json!(["one"]));
    apply(&mut s, "close", "close", json!({}));
    assert!(
        s.apply(&event(
            &s,
            "archive",
            "archive",
            json!({"keep_workspace":true})
        ))
        .is_err()
    );
    apply(
        &mut s,
        "archive",
        "archive",
        json!({"complete":true,"keep_workspace":false}),
    );
    assert!(
        s.apply(&event(&s, "archive", "archive", json!({"complete":true})))
            .is_err()
    );
    apply(&mut s, "delete", "delete", json!({"workspace":true}));
    assert!(
        s.apply(&event(&s, "future.extension", "future", json!({})))
            .is_err()
    );
}

#[test]
fn companion_cannot_gain_execution_capabilities() {
    let mut s = AuthoritativeState::default();
    let root = "a".repeat(32);
    apply(
        &mut s,
        "session",
        "session",
        json!({"id":crate::companion_id(&root),"cwd":"","companion":{"root":root}}),
    );
    assert!(
        s.apply(&event(&s, "turn.start", "turn_start", json!({"id":"bad"})))
            .is_err()
    );
    let exchange = json!({"input":"observe","reply":{"role":"assistant","text":"done"},"observation":{"companion":s.session["id"],"exchange":"x"}});
    apply(
        &mut s,
        "companion.exchange",
        "companion_exchange",
        exchange.clone(),
    );
    assert!(
        s.apply(&event(
            &s,
            "companion.exchange",
            "companion_exchange",
            exchange
        ))
        .is_err()
    );
    apply(
        &mut s,
        "companion.boundary",
        "companion_boundary",
        json!({"grounding":"accepted"}),
    );
    assert_eq!(s.companion_context, 1);
}

mod go_reference {
    use super::*;

    #[test]
    fn retained_go_authority_fixtures_match_acceptance_and_projection() {
        // generated by sdk/go/event.State at the migration base, not a second
        // Rust implementation.
        let fixtures: Value =
            serde_json::from_str(include_str!("../../tests/fixtures/authority-go.json")).unwrap();
        for case in fixtures.as_array().unwrap() {
            let mut s = AuthoritativeState::default();
            for (index, step) in list(case, "steps").iter().enumerate() {
                let context = format!(
                    "{} step {} ({})",
                    text(case, "name"),
                    index,
                    text(&step["event"], "type")
                );
                let before = s.clone();
                let preflight = s.validate_event(&step["event"]);
                let result = s.apply(&step["event"]);
                assert_eq!(preflight.is_ok(), result.is_ok(), "{context}");
                if result.is_err() {
                    assert_eq!(s, before, "{context}: rejected transition mutated state");
                }
                assert_eq!(
                    result.is_ok(),
                    flag(step, "accepted"),
                    "{context}: {result:?}"
                );
                assert_eq!(s.last_seq, number(step, "last_seq"), "{context}");
                assert_eq!(
                    s.turn.as_deref().unwrap_or_default(),
                    text(step, "turn"),
                    "{context}"
                );
                assert_eq!(s.closed, flag(step, "closed"), "{context}");
                assert_eq!(
                    s.view.compaction_paused.as_deref().unwrap_or_default(),
                    text(step, "paused"),
                    "{context}"
                );
                assert_eq!(s.view.title, text(step, "title"), "{context}");
                let expected_messages: Vec<model::Message> = list(step, "messages")
                    .iter()
                    .cloned()
                    .map(|value| serde_json::from_value(value).unwrap())
                    .collect();
                assert_eq!(s.messages(), expected_messages, "{context}");
                let expected_queue: Vec<Input> = list(step, "queue")
                    .iter()
                    .cloned()
                    .map(|value| serde_json::from_value(value).unwrap())
                    .collect();
                assert_eq!(s.queue(), expected_queue, "{context}");
                let expected_memory: Vec<crate::Fact> = list(step, "memory")
                    .iter()
                    .cloned()
                    .map(|value| serde_json::from_value(value).unwrap())
                    .collect();
                let actual_memory: Vec<crate::Fact> = s
                    .memory_order
                    .iter()
                    .map(|id| serde_json::from_value(s.memory[id].clone()).unwrap())
                    .collect();
                assert_eq!(actual_memory, expected_memory, "{context}");
                assert_eq!(s.voice_context(), text(step, "voice_context"), "{context}");
            }
        }
    }
}

mod admission_tests {
    use super::*;

    fn event(seq: u64, kind: &str, key: &str, payload: Value) -> Value {
        let mut value = json!({"seq":seq,"time":"2026-10-23T12:00:00Z","type":kind});
        value[key] = payload;
        value
    }
    #[test]
    fn prepared_message_is_retained_without_redecoding_or_early_mutation() {
        let mut state = AuthoritativeState::default();
        state
            .apply(&event(
                1,
                "session",
                "session",
                json!({"id":"s","cwd":"/tmp"}),
            ))
            .unwrap();
        state
            .apply(&event(2, "turn.start", "turn_start", json!({"id":"t"})))
            .unwrap();
        let raw = event(
            3,
            "message",
            "message",
            json!({"role":"assistant",
            "text":"owned model text","replay":{"provider":"fixture","items":[{"opaque":true}]},
            "future":{"retained":true}}),
        );
        let before = state.clone();
        let prepared = state.prepare(&raw).unwrap();
        assert_eq!(state, before);
        assert!(prepared.message.is_some());
        drop(prepared);
        assert_eq!(state, before);

        let prepared = state.prepare(&raw).unwrap();
        state.apply_prepared(prepared).unwrap();
        assert_eq!(state.messages()[0].text, "owned model text");
        assert_eq!(state.message_records[0], raw["message"]);

        let raw = event(
            4,
            "message",
            "message",
            json!({"role":"assistant","text":"stale"}),
        );
        let prepared = state.prepare(&raw).unwrap();
        state
            .apply(&event(4, "meta", "meta", json!({"title":"intervening"})))
            .unwrap();
        let before = state.clone();
        let error = state.apply_prepared(prepared).unwrap_err();
        assert_eq!(
            error.message,
            "prepared event is stale; admit it again against the current sequence"
        );
        assert_eq!(state, before);
    }

    #[test]
    fn unrelated_payloads_cannot_replace_the_waiting_control_operation() {
        let mut state = AuthoritativeState::default();
        for raw in [
            event(1, "session", "session", json!({"id":"s","cwd":"/"})),
            event(2, "turn.start", "turn_start", json!({"id":"t"})),
            event(
                3,
                "approval",
                "approval",
                json!({"id":"approved","effect":"write"}),
            ),
            event(
                4,
                "question",
                "question",
                json!({"id":"question","questions":[]}),
            ),
        ] {
            state.apply(&raw).unwrap();
        }
        let mut unrelated = event(5, "future.extension", "approval", json!({"id":"spoofed"}));
        unrelated["question"] = json!({"id":"spoofed"});
        state.apply(&unrelated).unwrap();
        assert_eq!(state.approval.as_ref().unwrap()["id"], "approved");
        assert_eq!(state.question.as_ref().unwrap()["id"], "question");
    }
    fn codemode_turn() -> AuthoritativeState {
        let mut state = AuthoritativeState::default();
        for raw in [
            event(1, "session", "session", json!({"id":"s","cwd":"/"})),
            event(2, "turn.start", "turn_start", json!({"id":"t"})),
            event(3, "message", "message", json!({"role":"user","text":"go"})),
            event(
                4,
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[
                    {"id":"outer","name":"codemode","arguments":{"source":"1"}},
                    {"id":"plain","name":"read_file","arguments":{"path":"x"}}]}),
            ),
        ] {
            state.apply(&raw).unwrap();
        }
        state
    }
    fn nested(seq: u64, parent: &str, id: &str, name: &str) -> Value {
        event(
            seq,
            "codemode.call",
            "codemode_call",
            json!({"parent":parent,"call":{"id":id,"name":name,"arguments":{}}}),
        )
    }
    fn nested_result(seq: u64, parent: &str, id: &str) -> Value {
        event(
            seq,
            "codemode.result",
            "codemode_result",
            json!({"parent":parent,"call":id,"text":"rows","facts":{"edit":{"path":"/w"}}}),
        )
    }
    #[test]
    fn mcp_selection_projection_keeps_success_order_without_model_messages() {
        let mut state = codemode_turn();
        let mut replay = state.clone();
        let mut log = Vec::new();
        let schema = |tool: &str| {
            json!({"name":format!("mcp__local__{tool}"),"parameters":{"type":"object"}}).to_string()
        };
        let direct = |id: &str, tool: &str| json!({"role":"assistant","tool_calls":[{"id":id,"name":"mcp_select_tool","arguments":{"server":"local","tool":tool}}]});
        let mut push = |kind: &str, key: &str, payload: Value| {
            let raw = event(state.last_seq + 1, kind, key, payload);
            state.apply(&raw).unwrap();
            log.push(raw);
        };
        push("message", "message", direct("direct", "zulu"));
        push(
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"direct","text":schema("zulu")}),
        );
        for (id, tool, failed, interrupted) in [
            ("nested", "alpha", false, false),
            ("failed", "refused", true, false),
            ("interrupted", "interrupted", false, true),
        ] {
            push(
                "codemode.call",
                "codemode_call",
                json!({"parent":"outer","call":{"id":id,"name":"mcp_select_tool","arguments":{"server":"local","tool":tool}}}),
            );
            push(
                "codemode.result",
                "codemode_result",
                json!({"parent":"outer","call":id,"text":schema(tool),"failed":failed,"interrupted":interrupted}),
            );
        }
        push("message", "message", direct("again", "zulu"));
        push(
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"again","text":schema("zulu")}),
        );
        for flag in ["failed", "interrupted", "skipped"] {
            let id = format!("direct-{flag}");
            push("message", "message", direct(&id, flag));
            let mut result = json!({"role":"tool","tool_call_id":id,"text":schema(flag)});
            result[flag] = json!(true);
            push("message", "message", result);
        }
        push(
            "codemode.call",
            "codemode_call",
            json!({"parent":"outer","call":{"id":"open","name":"mcp_select_tool","arguments":{"server":"local","tool":"unanswered"}}}),
        );
        assert_eq!(
            state
                .mcp_selections
                .iter()
                .map(|selection| selection.call.arguments["tool"].as_str().unwrap())
                .collect::<Vec<_>>(),
            ["zulu", "alpha", "zulu"]
        );
        assert!(
            !state
                .messages()
                .iter()
                .any(|message| message.text.contains("mcp__local__alpha"))
        );
        let before = state.clone();
        assert!(
            state
                .apply(&nested_result(state.last_seq + 1, "wrong-parent", "open"))
                .is_err()
        );
        assert_eq!(state, before);
        let mut text_replay = codemode_turn();
        for raw in log {
            let encoded = serde_json::to_string(&raw).unwrap();
            let line = bytes::Bytes::from(encoded.clone());
            let selections = text_replay.mcp_selections.len();
            replay.apply_line(&raw, &line).unwrap();
            text_replay.apply_text(&encoded, &line).unwrap();
            if text_replay.mcp_selections.len() > selections {
                let selection = text_replay.mcp_selections.last().unwrap();
                let Retained::Line(retained) = &selection.result else {
                    panic!("selection copied its payload")
                };
                assert_eq!(retained.as_ptr(), line.as_ptr());
                let copied = selection.clone();
                assert!(Arc::ptr_eq(&selection.call, &copied.call));
            }
        }
        assert_eq!(state, replay);
        assert_eq!(state, text_replay);
    }

    fn marked(seq: u64, parent: &str, id: &str, recipe: u32, stage: u32) -> Value {
        let mut raw = nested(seq, parent, id, "read_file");
        raw["codemode_call"]["deferred"] = json!({
            "recipe":recipe,"stage":stage,"demanded_at":"2026-10-29T00:00:00Z"
        });
        raw
    }

    #[test]
    fn deferred_admission_rejects_mixing_and_invalid_metadata_without_mutation() {
        let state = codemode_turn();
        for (first, second) in [
            (
                nested(5, "outer", "n1", "shell"),
                marked(6, "outer", "n2", 0, 0),
            ),
            (
                marked(5, "outer", "n1", 0, 0),
                nested(6, "outer", "n2", "shell"),
            ),
            (
                marked(5, "outer", "n1", 0, 0),
                marked(6, "outer", "n2", 1, 1),
            ),
            (
                marked(5, "outer", "n1", 0, 0),
                marked(6, "outer", "n2", 0, 0),
            ),
        ] {
            let mut copy = state.clone();
            copy.apply(&first).unwrap();
            let before = copy.clone();
            assert!(copy.apply(&second).is_err());
            assert_eq!(copy, before);
        }
        for raw in [
            marked(5, "outer", "n1", 32, 0),
            marked(5, "outer", "n1", 0, 32),
            {
                let mut raw = marked(5, "outer", "n1", 0, 0);
                raw["codemode_call"]["call"]["name"] = json!("shell");
                raw
            },
            {
                let mut raw = marked(5, "outer", "n1", 0, 0);
                raw["codemode_call"]["deferred"]
                    .as_object_mut()
                    .unwrap()
                    .remove("demanded_at");
                raw
            },
        ] {
            let mut copy = state.clone();
            assert!(copy.apply(&raw).is_err(), "{raw}");
            assert_eq!(copy, state);
        }
    }

    #[test]
    fn deferred_stages_and_ordinals_survive_closure() {
        let mut state = codemode_turn();
        state.apply(&marked(5, "outer", "n1", 0, 2)).unwrap();
        state.apply(&nested_result(6, "outer", "n1")).unwrap();
        assert!(state.apply(&marked(7, "outer", "n2", 0, 2)).is_err());
        assert!(state.apply(&marked(7, "outer", "n1", 1, 2)).is_err());
        assert!(state.apply(&marked(7, "outer", "n2", 1, 1)).is_err());
        state.apply(&marked(7, "outer", "n2", 1, 2)).unwrap();
        state.apply(&nested_result(8, "outer", "n2")).unwrap();
        state.apply(&marked(9, "outer", "n3", 2, 4)).unwrap();
        let native = event(
            10,
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[
                {"id":"n1","name":"read_file","arguments":{}}
            ]}),
        );
        assert!(
            state.apply(&native).is_err(),
            "closed nested ids remain reserved"
        );
        let answer = event(
            10,
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"n1","text":"spoofed"}),
        );
        assert!(
            state.apply(&answer).is_err(),
            "nested replies cannot enter model context"
        );
        let line = bytes::Bytes::from(serde_json::to_vec(&answer).unwrap());
        assert!(
            state.apply_line(&answer, &line).is_err(),
            "line replay also rejects nested replies as messages"
        );
    }

    #[test]
    fn deferred_closure_matches_both_ids_and_keeps_admission_order() {
        let mut state = codemode_turn();
        state
            .apply(&event(
                5,
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[
                    {"id":"other","name":"codemode","arguments":{}}
                ]}),
            ))
            .unwrap();
        state.apply(&marked(6, "outer", "n1", 0, 0)).unwrap();
        assert!(state.apply(&marked(7, "other", "n2", 0, 0)).is_err());
        state.apply(&marked(7, "outer", "n2", 1, 0)).unwrap();
        state.apply(&marked(8, "outer", "n3", 2, 0)).unwrap();
        assert!(state.apply(&nested_result(9, "other", "n2")).is_err());
        state.apply(&nested_result(9, "outer", "n2")).unwrap();
        assert_eq!(
            state
                .open_nested_calls()
                .into_iter()
                .map(|(c, _)| c.id)
                .collect::<Vec<_>>(),
            ["n1", "n3"]
        );
        let result = event(
            10,
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"outer","text":"done"}),
        );
        assert!(state.apply(&result).is_err());
        state.apply(&nested_result(10, "outer", "n1")).unwrap();
        assert!(state.apply(&nested_result(11, "outer", "n1")).is_err());
        state.apply(&nested_result(11, "outer", "n3")).unwrap();
        state.apply(&marked(12, "other", "n4", 0, 0)).unwrap();
    }

    #[test]
    fn deferred_open_hard_cap_allows_32_and_blocks_another_call() {
        let mut state = codemode_turn();
        for recipe in 0..32 {
            state
                .apply(&marked(
                    5 + u64::from(recipe),
                    "outer",
                    &format!("n{recipe}"),
                    recipe,
                    0,
                ))
                .unwrap();
        }
        assert_eq!(state.open_nested_calls().len(), 32);
        let before = state.clone();
        assert!(
            state
                .apply(&nested(37, "outer", "extra", "read_file"))
                .is_err()
        );
        assert_eq!(state, before);
    }

    #[test]
    fn not_started_execution_rejects_timestamp_extras() {
        let mut state = codemode_turn();
        state.apply(&marked(5, "outer", "n1", 0, 0)).unwrap();
        let before = state.clone();
        for field in [
            "start",
            "queue_ms",
            "finished_at",
            "joined_at",
            "cleanup_ms",
        ] {
            let mut result = nested_result(6, "outer", "n1");
            result["codemode_result"]["failed"] = json!(true);
            result["codemode_result"]["execution"] = json!({"state":"not_started"});
            result["codemode_result"]["execution"][field] = json!("2026-10-29T00:00:00Z");
            assert!(
                state.apply(&result).is_err(),
                "not-started cannot retain {field}"
            );
            assert_eq!(state, before);
        }
        let mut result = nested_result(6, "outer", "n1");
        result["codemode_result"]["failed"] = json!(true);
        result["codemode_result"]["execution"] = json!({"state":"not_started"});
        state.apply(&result).unwrap();
    }

    #[test]
    fn deferred_execution_facts_require_a_known_worker_lifetime() {
        let mut state = codemode_turn();
        state.apply(&marked(5, "outer", "n1", 0, 0)).unwrap();
        let mut result = nested_result(6, "outer", "n1");
        result["codemode_result"]["execution"] = json!({"state":"not_started"});
        assert!(state.apply(&result).is_err(), "not-started must fail");
        result["codemode_result"]["failed"] = json!(true);
        state.apply(&result).unwrap();
        state.apply(&marked(7, "outer", "n2", 1, 0)).unwrap();
        let mut result = nested_result(8, "outer", "n2");
        result["codemode_result"]["execution"] = json!({"state":"finished","queue_ms":2,
            "finished_at":"2026-10-28T00:00:00Z","joined_at":"2026-10-27T00:00:00Z","cleanup_ms":3});
        assert!(
            state.apply(&result).is_err(),
            "finished requires actual run"
        );
        result["codemode_result"]["run"] = json!({"start":"2026-10-29T00:00:00Z","duration_ms":1});
        state.apply(&result).unwrap(); // wall clocks may move backwards.
        state.apply(&marked(9, "outer", "n3", 2, 0)).unwrap();
        let mut result = nested_result(10, "outer", "n3");
        result["codemode_result"]["failed"] = json!(true);
        result["codemode_result"]["interrupted"] = json!(true);
        result["codemode_result"]["execution"] = json!({"state":"not_started"});
        assert!(
            state.apply(&result).is_err(),
            "unknown recovery has no execution facts"
        );
        result["codemode_result"]
            .as_object_mut()
            .unwrap()
            .remove("execution");
        state.apply(&result).unwrap();
        state
            .apply(&nested(11, "outer", "legacy", "read_file"))
            .unwrap();
        let mut result = nested_result(12, "outer", "legacy");
        result["codemode_result"]["failed"] = json!(true);
        result["codemode_result"]["execution"] = json!({"state":"not_started"});
        assert!(
            state.apply(&result).is_err(),
            "execution requires marked admission"
        );
    }

    #[test]
    fn marked_reads_admit_and_complete_in_reverse_order() {
        let mut state = codemode_turn();
        let before = state.messages();
        for (seq, id, recipe) in [(5, "n1", 0), (6, "n2", 1)] {
            let mut raw = nested(seq, "outer", id, "read_file");
            raw["codemode_call"]["deferred"] = json!({
                "recipe":recipe,"stage":0,"demanded_at":"2026-10-29T00:00:00Z"
            });
            state
                .apply(&raw)
                .expect("same-stage marked reads may overlap");
        }
        state.apply(&nested_result(7, "outer", "n2")).unwrap();
        let end = event(8, "turn.end", "turn_end", json!({"id":"t","status":"done"}));
        assert!(
            state.apply(&end).is_err(),
            "the first admission is still open"
        );
        state.apply(&nested_result(8, "outer", "n1")).unwrap();
        assert_eq!(state.messages(), before, "nested reads stay out of context");
    }

    #[test]
    fn nested_calls_stay_out_of_context_and_close_in_order() {
        let mut state = codemode_turn();
        let messages = state.messages();
        state.apply(&nested(5, "outer", "n1", "read_file")).unwrap();
        assert_eq!(
            state
                .open_nested_calls()
                .into_iter()
                .map(|(c, p)| (c.id, p))
                .collect::<Vec<_>>(),
            vec![("n1".into(), "outer".into())]
        );
        let finish = event(
            6,
            "message",
            "message",
            json!({"role":"tool","tool_call_id":"outer","text":"done"}),
        );
        assert!(
            state
                .apply(&finish)
                .unwrap_err()
                .message
                .contains("nested call is open")
        );
        let end = event(6, "turn.end", "turn_end", json!({"id":"t","status":"done"}));
        assert!(state.apply(&end).is_err());
        state.apply(&nested_result(6, "outer", "n1")).unwrap();
        assert_eq!(state.open_nested_calls().len(), 0);
        assert!(state.touched.contains("/w"));
        assert_eq!(
            state.messages(),
            messages,
            "nested calls never reach model context"
        );
        assert_eq!(state.message_records.len(), messages.len());
        let mut finish = finish;
        finish["seq"] = json!(7);
        state.apply(&finish).unwrap();
        assert_eq!(state.open_calls().len(), 1);
    }
    #[test]
    fn nested_call_admission_rejects_orphans_duplicates_and_forbidden_tools() {
        let state = codemode_turn();
        for (raw, reason) in [
            (nested(5, "plain", "n1", "read_file"), "open codemode call"),
            (
                nested(5, "missing", "n1", "read_file"),
                "open codemode call",
            ),
            (nested(5, "outer", "n1", "plan"), "cannot call plan"),
            (nested(5, "outer", "n1", "codemode"), "cannot call codemode"),
            (
                nested(5, "outer", "n1", "session_send"),
                "cannot call session_send",
            ),
            (nested(5, "outer", "plain", "read_file"), "duplicate"),
            (nested(5, "outer", "outer", "read_file"), "duplicate"),
            (nested(5, "outer", "", "read_file"), "needs an id"),
            (nested_result(5, "outer", "n1"), "open nested call"),
        ] {
            let mut copy = state.clone();
            let error = copy.apply(&raw).unwrap_err().message;
            assert!(error.contains(reason), "{raw}: {error}");
            assert_eq!(copy, state);
        }
        let mut state = state;
        state.apply(&nested(5, "outer", "n1", "read_file")).unwrap();
        assert!(state.apply(&nested(6, "outer", "n2", "read_file")).is_err());
        assert!(state.apply(&nested_result(6, "outer", "other")).is_err());
        assert!(state.apply(&nested_result(6, "plain", "n1")).is_err());
        state.apply(&nested_result(6, "outer", "n1")).unwrap();
        let reused = state
            .apply(&nested(7, "outer", "n1", "read_file"))
            .unwrap_err();
        assert!(reused.message.contains("duplicate"));
    }
    /// The turn's tracked calls match a scan of its decoded messages.
    fn check_turn_calls(state: &AuthoritativeState) {
        let messages: Vec<_> = state.turn_messages().collect();
        let answered: BTreeSet<_> = messages
            .iter()
            .filter(|m| m.role == "tool")
            .map(|m| m.tool_call_id.as_str())
            .collect();
        let open: Vec<_> = messages
            .iter()
            .flat_map(|m| &m.tool_calls)
            .filter(|call| !answered.contains(call.id.as_str()))
            .cloned()
            .collect();
        assert_eq!(state.open_calls(), open);
        assert_eq!(
            state.turn_open,
            open.into_iter().map(|call| (call.id, call.name)).collect()
        );
        let ids: BTreeSet<_> = state
            .turn_messages()
            .flat_map(|m| {
                let calls = m.tool_calls.into_iter().map(|call| call.id);
                calls.chain((!m.tool_call_id.is_empty()).then_some(m.tool_call_id))
            })
            .collect();
        assert_eq!(state.turn_call_ids, ids);
    }
    #[test]
    fn nested_call_admission_follows_the_turns_calls_and_answers() {
        let mut state = codemode_turn();
        check_turn_calls(&state);
        let apply = |state: &mut AuthoritativeState, kind: &str, key: &str, p: Value| {
            let raw = event(state.last_seq + 1, kind, key, p);
            let result = state.apply(&raw).map_err(|error| error.message);
            check_turn_calls(state);
            result
        };
        let answer = |id: &str| json!({"role":"tool","tool_call_id":id,"text":"ok"});
        let call = |parent: &str, id: &str| json!({"parent":parent,"call":{"id":id,"name":"read_file","arguments":{}}});
        apply(&mut state, "message", "message", answer("plain")).unwrap();
        // an answered call's id stays taken.
        let error = apply(
            &mut state,
            "codemode.call",
            "codemode_call",
            call("outer", "plain"),
        );
        assert!(error.unwrap_err().contains("duplicate"));
        apply(&mut state, "message", "message", answer("outer")).unwrap();
        // an answered codemode call is no longer a parent.
        let error = apply(
            &mut state,
            "codemode.call",
            "codemode_call",
            call("outer", "n1"),
        );
        assert!(error.unwrap_err().contains("open codemode call"));
        apply(
            &mut state,
            "turn.end",
            "turn_end",
            json!({"id":"t","status":"done"}),
        )
        .unwrap();
        apply(&mut state, "turn.start", "turn_start", json!({"id":"u"})).unwrap();
        apply(
            &mut state,
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"again","name":"codemode","arguments":{"source":"1"}}]}),
        )
        .unwrap();
        // a new turn neither keeps the last turn's parents nor its ids.
        let error = apply(
            &mut state,
            "codemode.call",
            "codemode_call",
            call("outer", "n1"),
        );
        assert!(error.unwrap_err().contains("open codemode call"));
        apply(
            &mut state,
            "codemode.call",
            "codemode_call",
            call("again", "plain"),
        )
        .unwrap();
        let result = json!({"parent":"again","call":"plain","text":"rows"});
        apply(&mut state, "codemode.result", "codemode_result", result).unwrap();
        let error = apply(
            &mut state,
            "codemode.call",
            "codemode_call",
            call("again", "again"),
        );
        assert!(error.unwrap_err().contains("duplicate"));
    }
    #[test]
    fn strict_server_payloads_reject_malformed_types_without_mutation() {
        let mut state = AuthoritativeState::default();
        state
            .apply(&event(1, "session", "session", json!({"id":"s","cwd":"/"})))
            .unwrap();
        for (kind, key, payload) in [
            ("archive", "archive", json!({"complete":"true"})),
            ("delete", "delete", json!({"workspace":"false"})),
            (
                "archive.review",
                "review",
                json!({"summary":"valid","labels":[5],"time":"2026-10-23T12:00:00Z"}),
            ),
            (
                "companion.boundary",
                "companion_boundary",
                json!({"grounding":17}),
            ),
            (
                "bug.report",
                "bug_report",
                json!({"id":"a".repeat(32),"action":"error","error":false}),
            ),
        ] {
            let before = state.clone();
            let raw = event(2, kind, key, payload);
            assert!(state.validate_event(&raw).is_err());
            assert!(state.apply(&raw).is_err());
            assert_eq!(state, before);
        }
    }

    #[test]
    fn workspace_and_archive_probes_treat_only_json_true_as_set() {
        let mut state = AuthoritativeState::default();
        assert!(!state.workspace_ready() && !state.workspace_pending());
        assert!(!state.archive_complete());
        for (workspace, ready) in [
            (json!({"ready":true}), true),
            (json!({"ready":false}), false),
            (json!({}), false),
            (json!({"ready":null}), false),
            (json!({"ready":"true"}), false),
            (json!({"ready":1}), false),
        ] {
            state.workspace = Some(workspace);
            assert_eq!(state.workspace_ready(), ready);
            assert_eq!(state.workspace_pending(), !ready);
        }
        for (archive, complete) in [
            (json!({"complete":true}), true),
            (json!({"complete":false}), false),
            (json!({}), false),
            (json!({"complete":"true"}), false),
        ] {
            state.archive = Some(archive);
            assert_eq!(state.archive_complete(), complete);
        }
    }
}

#[test]
fn reclaim_fence_is_private_and_cannot_be_replaced_or_deleted() {
    let mut s = AuthoritativeState::default();
    let id = "a".repeat(32);
    let handle = "b".repeat(32);
    let incarnation = "c".repeat(32);
    let cwd = format!("/state/volumes/live/{handle}/data");
    let binding = json!({"version":1,"session_id":id,"handle":handle,"incarnation":incarnation,"generation":"d".repeat(32),"path":cwd});
    apply(
        &mut s,
        "session",
        "session",
        json!({"id":id,"incarnation":incarnation,"cwd":cwd,"volume":{"handle":handle,"request_hash":"e".repeat(64),"inputs":[]}}),
    );
    apply(
        &mut s,
        "workspace_ready",
        "workspace_ready",
        json!({"id":id,"path":cwd,"creation_ownership":binding}),
    );
    assert!(
        s.workspace
            .as_ref()
            .unwrap()
            .get("creation_ownership")
            .is_none()
    );
    let receipt =
        json!({"archive":{"expected_turn":"","keep_workspace":{"version":1,"binding":binding}}});
    for bad in [
        "",
        "not-hex",
        &"g".repeat(32),
        &"a".repeat(31),
        &"a".repeat(33),
        &"C".repeat(32),
    ] {
        let mut matched = s.clone();
        matched.session["incarnation"] = json!(bad);
        matched.creation_ownership.as_mut().unwrap()["incarnation"] = json!(bad);
        let mut bad_receipt = receipt.clone();
        bad_receipt["archive"]["keep_workspace"]["binding"]["incarnation"] = json!(bad);
        assert!(
            matched
                .apply(&event(&matched, "close", "close", bad_receipt))
                .is_err(),
            "{bad:?}"
        );
    }
    let mut legacy = s.clone();
    apply(&mut legacy, "close", "close", json!({}));
    assert!(
        legacy
            .apply(&event(&legacy, "close", "close", receipt.clone()))
            .is_err()
    );
    apply(&mut s, "close", "close", receipt.clone());
    for (phase, complete) in [("armed", false), ("retired", false), ("reclaimed", true)] {
        assert!(s.apply(&event(&s, "close", "close", json!({}))).is_err());
        assert!(
            s.apply(&event(&s, "close", "close", receipt.clone()))
                .is_err()
        );
        assert!(s.apply(&event(&s, "delete", "delete", json!({}))).is_err());
        assert!(
            s.apply(&event(
                &s,
                "archive",
                "archive",
                json!({"reclaim_phase":phase,"complete":!complete})
            ))
            .is_err()
        );
        apply(
            &mut s,
            "archive",
            "archive",
            json!({"reclaim_phase":phase,"complete":complete}),
        );
    }
    assert!(s.apply(&event(&s, "delete", "delete", json!({}))).is_err());
}

/// The header, sources and records of a session made before its sources.
fn early_session() -> (AuthoritativeState, Value, Value) {
    let id = "a".repeat(32);
    let volume = "b".repeat(32);
    let cwd = format!("/state/volumes/live/{volume}/data");
    let mut s = AuthoritativeState::default();
    apply(
        &mut s,
        "session",
        "session",
        json!({"id":id,"cwd":cwd,"volume":{"handle":volume,"request_hash":"c".repeat(64),
            "requested":[{"name":"app","repository":"https://example.com/app.git"}],"inputs":[]}}),
    );
    let sources = json!({"inputs":[{"name":"app","repository":"https://example.com/app.git",
        "branch":"main","commit":"d".repeat(40)}]});
    (s, sources, json!({"id":id,"path":cwd}))
}

#[test]
fn an_early_session_queues_input_but_runs_no_turn_before_its_sources() {
    let (mut s, sources, ready) = early_session();
    let refused = |s: &AuthoritativeState, kind: &str, key: &str, p: &Value| {
        assert!(
            s.clone().apply(&event(s, kind, key, p.clone())).is_err(),
            "accepted {kind}"
        );
    };
    apply(
        &mut s,
        "input",
        "input",
        json!({"id":"in","mode":"queue","text":"run"}),
    );
    assert_eq!(s.queue().len(), 1);
    assert!(!s.runnable());
    refused(&s, "turn.start", "turn_start", &json!({"id":"t"}));
    refused(&s, "workspace_ready", "workspace_ready", &ready);
    // a source that was not asked for, or none.
    let mut other = sources.clone();
    other["inputs"][0]["name"] = json!("other");
    refused(&s, "workspace_sources", "workspace_sources", &other);
    refused(
        &s,
        "workspace_sources",
        "workspace_sources",
        &json!({"inputs":[]}),
    );
    apply(
        &mut s,
        "workspace_sources",
        "workspace_sources",
        sources.clone(),
    );
    assert_eq!(s.session["volume"]["inputs"], sources["inputs"]);
    let view = s.view.session.volume.as_ref().unwrap();
    assert_eq!(view.inputs[0].commit, "d".repeat(40));
    // a retry never follows a newer commit.
    refused(&s, "workspace_sources", "workspace_sources", &sources);
    refused(&s, "turn.start", "turn_start", &json!({"id":"t"}));
    apply(&mut s, "workspace_ready", "workspace_ready", ready);
    apply(&mut s, "turn.start", "turn_start", json!({"id":"t"}));
}

#[test]
fn a_retry_clears_the_recorded_failure() {
    let (mut s, ..) = early_session();
    let retry = event(&s, "workspace_retry", "workspace_retry", json!({}));
    assert!(s.clone().apply(&retry).is_err(), "nothing failed");
    apply(
        &mut s,
        "workspace_error",
        "workspace_error",
        json!({"phase":"sources","message":"no such branch"}),
    );
    assert!(s.workspace_error().is_some());
    apply(&mut s, "workspace_retry", "workspace_retry", json!({}));
    assert!(s.workspace_error().is_none() && s.workspace_pending());
}
