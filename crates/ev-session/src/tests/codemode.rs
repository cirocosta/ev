mod attachments;
mod failures;

use super::*;

fn program(id: &str, source: &str) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: id.into(),
            name: "codemode".into(),
            arguments: json!({ "source": source }),
        }],
        ..Default::default()
    }
}
fn kinds(session: &Session) -> Vec<String> {
    session
        .events()
        .iter()
        .map(|e| text(e, "type").to_owned())
        .collect()
}
fn outer(session: &Session, id: &str) -> Value {
    session
        .events()
        .iter()
        .find(|e| text(&e["message"], "tool_call_id") == id)
        .map_or_else(|| panic!("no result for {id}"), |e| e["message"].clone())
}
fn ask(session: &Session) {
    let mut owner = lock(&session.inner);
    owner.state.session["settings"]["permissions"] = json!("ask");
    owner.state.view.session.settings.permissions = "ask".into();
}

#[test]
fn program_reduces_tool_data_without_sending_it_to_the_model() {
    let source = r#"(let rows (json (get (call "read_file" (object "path" "rows.json" "line_count" 2000)) "data" "content"))
        (reduce total 0 row (filter r rows (= (get r "status") "paid")) (+ total (get row "amount"))))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    let rows: Vec<Value> = (0..300)
        .map(|i| json!({"id":i,"status":if i % 3 == 0 {"paid"} else {"open"},"amount":i,"note":"SECRET-MARKER"}))
        .collect();
    let lines: Vec<String> = rows.iter().map(Value::to_string).collect();
    fs::write(
        root.join("rows.json"),
        format!("[\n{}\n]\n", lines.join(",\n")),
    )
    .unwrap();
    session.submit("client", input("sum paid")).unwrap();
    done(&session);
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], false, "{result}");
    assert_eq!(text(&result, "text"), "14850");
    assert!(result["run"]["duration_ms"].is_u64());
    let events = session.events();
    let call = events
        .iter()
        .position(|e| text(e, "type") == "codemode.call")
        .unwrap();
    let nested = &events[call]["codemode_call"];
    assert_eq!(nested["parent"], "outer");
    assert_eq!(nested["call"]["name"], "read_file");
    let finished = events
        .iter()
        .position(|e| text(e, "type") == "codemode.result")
        .unwrap();
    assert!(call < finished);
    assert!(
        events[finished]["codemode_result"]["text"]
            .as_str()
            .unwrap()
            .contains("SECRET-MARKER")
    );
    let requests = lock(&script.requests);
    assert!(requests[0].tools.iter().any(|t| t.name == "codemode"));
    let followup: Vec<_> = requests[1].messages.iter().map(|m| &**m).collect();
    let followup = serde_json::to_string(&followup).unwrap();
    assert!(
        !followup.contains("SECRET-MARKER"),
        "nested results stay out of context"
    );
    let owner = lock(&session.inner);
    assert!(
        owner
            .state
            .message_records
            .iter()
            .all(|m| !m.value().to_string().contains("SECRET-MARKER"))
    );
    drop(owner);
    drop(requests);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn program_sums_a_complete_window_and_reads_uncapped_shell_data() {
    let source = r#"(list
        (len (get (call "shell" (object "action" "run" "command" "head -c 300000 /dev/zero | tr '\\0' x" "yield_ms" 5000)) "data" "output"))
        (get (call "read_file" (object "path" "crlf" "start_line" 2 "line_count" 1)) "data"))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("crlf"), "a\r\nb\r\nc").unwrap();
    session.submit("client", input("measure")).unwrap();
    done(&session);
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], false, "{result}");
    let value: Value = serde_json::from_str(text(&result, "text")).unwrap();
    assert_eq!(value[0], 300_000);
    assert_eq!(value[1]["content"], "b\r\n");
    assert_eq!(value[1]["truncated"], true);
    let shell = session
        .events()
        .into_iter()
        .find(|e| text(e, "type") == "codemode.result")
        .unwrap();
    // the journal keeps the usual presentation cap.
    assert!(text(&shell["codemode_result"], "text").len() <= ev_tools::MAX_OUTPUT);
    assert_eq!(
        shell["codemode_result"]["facts"]["shell"]["truncated"],
        true
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_program_result_enters_context_capped_and_its_end_survives() {
    let source = r#"(concat
        (get (call "shell" (object "action" "run" "command" "head -c 300000 /dev/zero | tr '\\0' x" "yield_ms" 5000)) "data" "output")
        "the end")"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("measure")).unwrap();
    done(&session);
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], false);
    let shown = text(&result, "text");
    assert!(shown.len() <= ev_tools::MAX_OUTPUT, "{}", shown.len());
    assert!(shown.contains("bytes omitted"));
    assert!(shown.trim_end_matches('"').ends_with("the end"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn nested_effects_are_journaled_before_approval_and_denial_stops_the_program() {
    let source = r#"(do (call "write_file" (object "path" "first" "content" "x"))
                        (call "write_file" (object "path" "second" "content" "y")))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    ask(&session);
    session.claim("client").unwrap();
    session.submit("client", input("write")).unwrap();
    wait(|| text(&session.info(), "status") == "approval");
    let order = kinds(&session);
    let intent = order.iter().position(|k| k == "codemode.call").unwrap();
    let approval = order.iter().position(|k| k == "approval").unwrap();
    assert!(intent < approval);
    let call = session.info()["approval"].clone();
    assert_eq!(call["tool"], "write_file");
    assert!(!root.join("first").exists());
    session
        .decide(
            "client",
            Decision {
                approval: text(&call, "id").into(),
                approved: false,
                reason: String::new(),
            },
        )
        .unwrap();
    done(&session);
    assert!(!root.join("first").exists() && !root.join("second").exists());
    let order = kinds(&session);
    assert_eq!(order.iter().filter(|k| *k == "codemode.call").count(), 1);
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], true);
    let message = text(&result, "text");
    assert!(message.contains("declined"), "{message}");
    assert!(message.contains("started=1 completed=0"), "{message}");
    assert!(!message.contains("earlier effects"), "{message}");
    // the decline says not to retry, so nothing may invite a rerun.
    assert!(!message.contains("rerunning"), "{message}");
    assert!(message.contains("write_file"), "{message}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_interrupt_at_an_approval_stops_the_program_without_a_decline() {
    let source = r#"(do (try-call "write_file" (object "path" "first" "content" "x"))
                        (call "write_file" (object "path" "second" "content" "y")))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    ask(&session);
    session.claim("client").unwrap();
    session.submit("client", input("write")).unwrap();
    wait(|| text(&session.info(), "status") == "approval");
    session.interrupt("client", "").unwrap();
    done(&session);
    let message = text(&outer(&session, "outer"), "text").to_owned();
    assert!(message.contains("before a decision"), "{message}");
    assert!(!message.contains("declined"), "{message}");
    assert!(message.contains("started=1 completed=0"), "{message}");
    assert!(!root.join("first").exists() && !root.join("second").exists());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn steering_stops_the_program_at_the_next_call() {
    let source = r#"(do (call "shell" (object "action" "run" "command" "sleep 0.4" "yield_ms" 5000))
                        (call "shell" (object "action" "run" "command" "touch ran")))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("run")).unwrap();
    wait(|| kinds(&session).iter().any(|k| k == "codemode.call"));
    session
        .submit("client", input("stop and reconsider"))
        .unwrap();
    done(&session);
    assert!(!root.join("ran").exists());
    let message = text(&outer(&session, "outer"), "text").to_owned();
    assert!(message.contains("new user input"), "{message}");
    assert!(message.contains("started=1 completed=1"), "{message}");
    assert!(message.contains("earlier effects may remain"), "{message}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_command_outliving_its_yield_stops_the_program_before_later_steps() {
    let source = r#"(do (call "shell" (object "command" "sleep 0.5; touch first" "yield_ms" 100))
                        (call "shell" (object "command" "touch second")))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("run")).unwrap();
    done(&session);
    let message = text(&outer(&session, "outer"), "text").to_owned();
    assert!(message.contains("sh1 is still running"), "{message}");
    assert!(message.contains("started=1 completed=0"), "{message}");
    assert!(
        !root.join("second").exists(),
        "a later step raced: {message}"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn interrupting_a_programs_step_is_not_reported_as_a_slow_command() {
    let source = r#"(do (call "shell" (object "command" "sleep 20"))
                        (call "shell" (object "command" "touch second")))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("run")).unwrap();
    // an earlier interrupt would stop the command from starting at all.
    wait(|| {
        kinds(&session)
            .iter()
            .any(|k| k == ev_protocol::TYPE_SHELL_LIFECYCLE)
    });
    session.interrupt("client", "").unwrap();
    done(&session);
    let message = text(&outer(&session, "outer"), "text").to_owned();
    assert!(message.contains("interrupted"), "{message}");
    assert!(message.contains("sh1 was still running"), "{message}");
    assert!(!message.contains("is still running after"), "{message}");
    assert!(!root.join("second").exists(), "{message}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_server_stop_during_a_programs_step_does_not_promise_the_command_lives() {
    let source = r#"(call "shell" (object "command" "sleep 20"))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("run")).unwrap();
    wait(|| {
        kinds(&session)
            .iter()
            .any(|k| k == ev_protocol::TYPE_SHELL_LIFECYCLE)
    });
    manager.shutdown().unwrap();
    let events = session.events();
    let phases: Vec<_> = events
        .iter()
        .filter(|e| text(e, "type") == ev_protocol::TYPE_SHELL_LIFECYCLE)
        .collect();
    assert!(
        phases
            .last()
            .is_some_and(|e| e.to_string().contains("exited")),
        "{phases:?}"
    );
    let message = text(&outer(&session, "outer"), "text").to_owned();
    assert!(!message.contains("keeps running"), "{message}");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn programs_cannot_reach_forbidden_or_unoffered_tools() {
    let script = Script::new(vec![
        program("nested", r#"(call "codemode" (object "source" "1"))"#),
        program(
            "planned",
            r#"(call "plan" (object "title" "t" "steps" (list)))"#,
        ),
        program("sessions", r#"(call "session_list" (object))"#),
        program("unknown", r#"(call "launch" (object))"#),
        program("unselected", r#"(call "mcp__local__zulu" (object))"#),
        program("syntax", "(let x"),
    ]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("try")).unwrap();
    done(&session);
    for (id, expected) in [
        ("nested", "cannot call codemode"),
        ("planned", "cannot call plan"),
        ("sessions", "call session_list directly instead"),
        ("unknown", "unknown or unavailable tool"),
        ("unselected", "not in the program that made it"),
        ("syntax", "line 1, column 1"),
    ] {
        let result = outer(&session, id);
        assert_eq!(result["failed"], true);
        assert!(text(&result, "text").contains(expected), "{id}: {result}");
        assert!(
            text(&result, "text").contains("no nested tools were started"),
            "{id}: {result}"
        );
        assert!(
            !text(&result, "text").contains("earlier effects may remain"),
            "{id}: {result}"
        );
    }
    assert!(!kinds(&session).iter().any(|k| k == "codemode.call"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failure_after_effect_free_calls_claims_no_effects() {
    for call in [
        r#"(call "read_file" {"path":"file"})"#,
        r#"(resolve (defer "read_file" {"path":"file"}))"#,
    ] {
        let source = format!(r#"(do {call} (get null "x"))"#);
        let script = Script::new(vec![program("outer", &source)]);
        let (root, manager, session) = fixture(&script);
        fs::write(root.join("file"), "x").unwrap();
        session.submit("client", input("read then fail")).unwrap();
        done(&session);
        let result = outer(&session, "outer");
        let message = text(&result, "text");
        assert_eq!(result["failed"], true, "{call}: {message}");
        assert!(
            message.contains("started=1 completed=1"),
            "{call}: {message}"
        );
        assert!(
            message.contains("no started call could have had an effect"),
            "{call}: {message}"
        );
        assert!(!message.contains("earlier effects"), "{call}: {message}");
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn forbidden_call_after_a_write_preserves_the_effect_warning() {
    let source = r#"(do (call "write_file" {"path":"first","content":"x"})
                         (call "session_list" {}))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("try")).unwrap();
    done(&session);
    assert_eq!(fs::read_to_string(root.join("first")).unwrap(), "x");
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], true);
    let message = text(&result, "text");
    assert!(
        message.contains("call session_list directly instead"),
        "{message}"
    );
    assert!(message.contains("started=1 completed=1"), "{message}");
    assert!(message.contains("earlier effects may remain"), "{message}");
    assert_eq!(
        kinds(&session)
            .iter()
            .filter(|k| *k == "codemode.call")
            .count(),
        1
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn restart_closes_the_open_nested_call_before_its_program() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        for (kind, key, payload) in [
            ("turn.start", "turn_start", json!({"id":"turn-one"})),
            ("message", "message", json!({"role":"user","text":"go"})),
            (
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"outer","name":"codemode","arguments":{"source":"(call \"shell\" (object))"}}]}),
            ),
            (
                "codemode.call",
                "codemode_call",
                json!({"parent":"outer","call":{"id":"inner","name":"shell","arguments":{"action":"run","command":"unknown"}}}),
            ),
        ] {
            session
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
    }
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    let session = manager.get(&id).unwrap();
    let events = session.events();
    let nested = events
        .iter()
        .position(|e| text(&e["codemode_result"], "call") == "inner")
        .unwrap();
    assert_eq!(events[nested]["codemode_result"]["interrupted"], true);
    assert!(text(&events[nested]["codemode_result"], "text").contains("outcome is unknown"));
    let program = events
        .iter()
        .position(|e| text(&e["message"], "tool_call_id") == "outer")
        .unwrap();
    let end = events
        .iter()
        .position(|e| text(e, "type") == "turn.end")
        .unwrap();
    assert!(nested < program && program < end);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fork_closes_an_open_nested_call_before_its_program() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    let boundary = {
        let mut owner = lock(&session.inner);
        for (kind, key, payload) in [
            ("turn.start", "turn_start", json!({"id":"turn-one"})),
            ("message", "message", json!({"role":"user","text":"go"})),
            (
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[{"id":"outer","name":"codemode","arguments":{"source":"1"}}]}),
            ),
            (
                "codemode.call",
                "codemode_call",
                json!({"parent":"outer","call":{"id":"inner","name":"read_file","arguments":{"path":"x"}}}),
            ),
            ("message", "message", json!({"role":"user","text":"later"})),
        ] {
            session
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
        owner.state.last_seq
    };
    let fork = manager.fork(&id, &new_id(), boundary).unwrap();
    let events = fork.events();
    let nested = events
        .iter()
        .position(|e| text(&e["codemode_result"], "call") == "inner")
        .unwrap();
    assert!(text(&events[nested]["codemode_result"], "text").contains("interrupted at fork"));
    let program = events
        .iter()
        .position(|e| text(&e["message"], "tool_call_id") == "outer")
        .unwrap();
    assert!(nested < program);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn programs_iterate_search_results_without_approval_in_ask_mode() {
    let source = r#"(let files (get (call "glob_files" {"pattern":"*.json","path":"parts"}) "data" "matches")
        (reduce total 0 f files (+ total (len (json (get (call "read_file" {"path":(concat "parts/" f)}) "data" "content"))))))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    ask(&session);
    fs::create_dir(root.join("parts")).unwrap();
    for (name, rows) in [("a.json", "[1,2]"), ("b.json", "[3]")] {
        fs::write(root.join("parts").join(name), rows).unwrap();
    }
    session.submit("client", input("count")).unwrap();
    done(&session);
    assert_eq!(text(&outer(&session, "outer"), "text"), "3");
    assert!(
        !kinds(&session).iter().any(|k| k == "approval"),
        "reads need no approval"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn admit_open_deferred_reads(session: &Session) -> u64 {
    let mut owner = lock(&session.inner);
    for (kind, key, payload) in [
        (
            "turn.start",
            "turn_start",
            json!({"id":"deferred-recovery"}),
        ),
        ("message", "message", json!({"role":"user","text":"go"})),
        (
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[
                {"id":"outer","name":"codemode","arguments":{"source":"1"}}
            ]}),
        ),
    ] {
        session
            .append(&mut owner, kind, key, payload, AppendClass::Normal)
            .unwrap();
    }
    for (recipe, id) in [(0, "read-a"), (1, "read-b"), (2, "read-c")] {
        session.append(&mut owner, "codemode.call", "codemode_call", json!({
            "parent":"outer","call":{"id":id,"name":"read_file","arguments":{"path":"unused"}},
            "deferred":{"recipe":recipe,"stage":0,"demanded_at":now()}
        }), AppendClass::Normal).unwrap();
    }
    owner.state.last_seq
}

fn assert_all_deferred_reads_reconciled(events: &[Value]) {
    let results: Vec<_> = events
        .iter()
        .filter(|e| text(e, "type") == "codemode.result")
        .collect();
    assert_eq!(
        results
            .iter()
            .map(|e| text(&e["codemode_result"], "call"))
            .collect::<Vec<_>>(),
        ["read-a", "read-b", "read-c"]
    );
    for event in &results {
        let result = &event["codemode_result"];
        assert_eq!(result["interrupted"], true);
        assert_eq!(result["failed"], true);
        assert!(result.get("run").is_none());
        assert!(result.get("execution").is_none());
        assert!(text(result, "text").contains("outcome is unknown"));
    }
    let parent = events
        .iter()
        .position(|e| text(&e["message"], "tool_call_id") == "outer")
        .unwrap();
    let end = events
        .iter()
        .position(|e| text(e, "type") == "turn.end")
        .unwrap();
    assert!(
        results.last().unwrap()["seq"].as_u64().unwrap() < events[parent]["seq"].as_u64().unwrap()
    );
    assert!(parent < end);
    assert_eq!(
        events
            .iter()
            .filter(|e| text(e, "type") == "codemode.call")
            .count(),
        3,
        "recovery never replays reads"
    );
}

#[test]
fn restart_reconciles_every_open_deferred_read_in_admission_order() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    admit_open_deferred_reads(&session);
    manager.shutdown().unwrap();
    drop(session);
    drop(manager);
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    let session = manager.get(&id).unwrap();
    assert_all_deferred_reads_reconciled(&session.events());
    assert_eq!(lock(&session.inner).state.open_nested_calls().len(), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn fork_reconciles_copied_reads_without_canceling_source_work() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    admit_open_deferred_reads(&session);
    let source_cancel = Arc::new(AtomicBool::new(false));
    let boundary = {
        let mut owner = lock(&session.inner);
        owner.cancel = Some(source_cancel.clone());
        session
            .append(
                &mut owner,
                "message",
                "message",
                json!({"role":"user","text":"fork here"}),
                AppendClass::Normal,
            )
            .unwrap();
        owner.state.last_seq
    };
    let source_events = session.events();
    let fork = manager.fork(&id, &new_id(), boundary).unwrap();
    assert_all_deferred_reads_reconciled(&fork.events());
    let after = session.events();
    assert_eq!(&after[..source_events.len()], source_events);
    assert_eq!(after.len(), source_events.len() + 1);
    assert_eq!(
        after.last().unwrap()["type"],
        ev_protocol::TYPE_FORK_CREATED
    );
    assert!(!source_cancel.load(Ordering::Relaxed));
    assert_eq!(lock(&session.inner).state.open_nested_calls().len(), 3);
    lock(&session.inner).cancel = None;
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn failed_reconciliation_append_keeps_children_and_parent_open() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    admit_open_deferred_reads(&session);
    let before = session.events();
    {
        let mut owner = lock(&session.inner);
        owner.journal.fail_next_write_after(0);
        assert!(
            session
                .end_turn(
                    &mut owner,
                    ev_protocol::model::Usage::default(),
                    Some("interrupted"),
                    true
                )
                .is_err()
        );
        assert_eq!(owner.state.open_nested_calls().len(), 3);
        assert!(owner.state.open_calls().iter().any(|c| c.id == "outer"));
        assert!(owner.state.turn.is_some());
    }
    assert_eq!(
        session.events(),
        before,
        "failed recovery cannot publish or close the parent"
    );
    {
        let mut owner = lock(&session.inner);
        session.repair_storage(&mut owner).unwrap();
    }
    assert_all_deferred_reads_reconciled(&session.events());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deferred_stages_read_concrete_paths_in_ask_mode_without_leaking_intermediates() {
    let source = r#"(let index (resolve (defer "read_file" {"path":"index.json"}))
        paths (json (get index "data" "content"))
        reads (map path paths (defer "read_file" {"path":path}))
        replies (resolve reads)
        (map reply replies (len (get reply "data" "content"))))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    ask(&session);
    let private_content = "PRIVATE-DEFERRED-CONTENT\n";
    fs::write(root.join("index.json"), r#"["second.txt","first.txt"]"#).unwrap();
    fs::write(root.join("first.txt"), private_content).unwrap();
    fs::write(root.join("second.txt"), "z\n").unwrap();
    session
        .submit("client", input("count staged files"))
        .unwrap();
    done(&session);

    let result = outer(&session, "outer");
    assert_eq!(result["failed"], false, "{result}");
    let lengths: Value = serde_json::from_str(text(&result, "text")).unwrap();
    assert_eq!(lengths, json!([2, private_content.len()]));
    let events = session.events();
    let calls: Vec<_> = events
        .iter()
        .enumerate()
        .filter(|(_, event)| text(event, "type") == "codemode.call")
        .collect();
    assert_eq!(calls.len(), 3);
    let first_call = &calls[0].1["codemode_call"];
    assert_eq!(first_call["deferred"]["recipe"], 0);
    assert_eq!(first_call["deferred"]["stage"], 0);
    let first_result = events
        .iter()
        .position(|event| event["codemode_result"]["call"] == first_call["call"]["id"])
        .unwrap();
    for (offset, (position, event)) in calls.iter().skip(1).enumerate() {
        assert!(
            first_result < *position,
            "stage two cannot be admitted before stage one closes"
        );
        let call = &event["codemode_call"];
        assert_eq!(call["deferred"]["recipe"], json!(offset + 1));
        assert_eq!(call["deferred"]["stage"], 1);
        assert_eq!(call["parent"], "outer");
    }
    for (position, event) in &calls {
        let call = &event["codemode_call"];
        let (finished, result) = events
            .iter()
            .enumerate()
            .find(|(_, candidate)| candidate["codemode_result"]["call"] == call["call"]["id"])
            .unwrap();
        assert!(*position < finished);
        let result = &result["codemode_result"];
        assert_eq!(result["failed"], false);
        assert_eq!(result["execution"]["state"], "finished");
        assert!(result["run"]["start"].is_string());
        assert!(result["run"]["duration_ms"].is_u64());
        assert!(result["execution"]["queue_ms"].is_u64());
        assert!(result["execution"]["cleanup_ms"].is_u64());
    }
    assert!(!kinds(&session).iter().any(|kind| kind == "approval"));
    assert_eq!(lock(&session.inner).state.open_nested_calls().len(), 0);
    for request in lock(&script.requests).iter() {
        let messages: Vec<_> = request.messages.iter().map(|message| &**message).collect();
        assert!(
            !serde_json::to_string(&messages)
                .unwrap()
                .contains("PRIVATE-DEFERRED-CONTENT")
        );
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deferred_recipe_reuse_runs_once_across_stages_and_unused_recipes_stay_inert() {
    let source = r#"(let unused (defer "read_file" {"path":"missing-undemanded"})
        shared (defer "read_file" {"path":"file"})
        first (resolve [shared shared])
        again (resolve shared)
        distinct (resolve (defer "read_file" {"path":"file"}))
        [(map reply first (get reply "data" "content"))
         (get again "data" "content") (get distinct "data" "content")])"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("file"), "exact\r\n").unwrap();
    session.submit("client", input("reuse recipe")).unwrap();
    done(&session);
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], false, "{result}");
    let result: Value = serde_json::from_str(text(&result, "text")).unwrap();
    assert_eq!(
        result,
        json!([["exact\r\n", "exact\r\n"], "exact\r\n", "exact\r\n"])
    );
    let events = session.events();
    let calls: Vec<_> = events
        .iter()
        .filter(|event| text(event, "type") == "codemode.call")
        .map(|event| &event["codemode_call"])
        .collect();
    assert_eq!(
        calls.len(),
        2,
        "reuse and unused construction must add no calls"
    );
    assert_eq!(calls[0]["deferred"]["recipe"], 1);
    assert_eq!(calls[0]["deferred"]["stage"], 0);
    assert_eq!(calls[1]["deferred"]["recipe"], 2);
    assert_eq!(
        calls[1]["deferred"]["stage"], 1,
        "cached-only demand must not consume a host stage"
    );
    assert_eq!(calls[0]["call"]["arguments"], calls[1]["call"]["arguments"]);
    assert_eq!(
        events
            .iter()
            .filter(|event| text(event, "type") == "codemode.result")
            .count(),
        2
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn named_csv_reduces_rows_without_exposing_cells_in_events() {
    let source = r#"(let reply (call "read_file" {"path":"ledger.csv","format":"csv_header"})
        rows (get reply "data" "rows")
        delayed (resolve (defer "read_file" {"path":"ledger.csv","format":"csv_header"}))
        {"total":(sum row rows (num (get row "value" "amount")))
         "first_row_end":(get delayed "data" "rows" 0 "end_line")})"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    fs::write(
        root.join("ledger.csv"),
        "amount,memo\r\n0007,\"PRIVATE_CSV_CELL\r\nnote\"\r\n-2,second\r\n",
    )
    .unwrap();
    session
        .submit("client", input("total the amount column"))
        .unwrap();
    done(&session);

    let result = outer(&session, "outer");
    assert_eq!(result["failed"], false, "{result}");
    let data: Value = serde_json::from_str(text(&result, "text")).unwrap();
    assert_eq!(data, json!({"total": 5, "first_row_end": 3}));
    let events = session.events();
    assert_eq!(
        events
            .iter()
            .filter(|event| text(event, "type") == "codemode.result")
            .count(),
        2
    );
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("PRIVATE_CSV_CELL")
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn invalid_deferred_batches_admit_no_valid_prefix() {
    for invalid in [
        r#"(defer "read_file" {"path":"file","unexpected":true})"#,
        r#"(defer "read_file" {"path":"file","format":"csv_header","line_count":0})"#,
        r#"(defer "read_file" {"path":false})"#,
        r#"(defer "grep_files" {"query":"["})"#,
        r#"(defer "glob_files" {"pattern":"*","limit":1001})"#,
    ] {
        let source = format!(r#"(resolve [(defer "read_file" {{"path":"file"}}) {invalid}])"#);
        let script = Script::new(vec![program("outer", &source)]);
        let (root, manager, session) = fixture(&script);
        fs::write(root.join("file"), "valid prefix").unwrap();
        session
            .submit("client", input("validate the complete batch"))
            .unwrap();
        done(&session);
        let result = outer(&session, "outer");
        assert_eq!(result["failed"], true, "{invalid}: {result}");
        assert!(
            text(&result, "text").contains("no nested tools were started"),
            "{invalid}: {result}"
        );
        assert!(
            !kinds(&session)
                .iter()
                .any(|kind| kind == "codemode.call" || kind == "codemode.result"),
            "{invalid}"
        );
        assert_eq!(lock(&session.inner).state.open_nested_calls().len(), 0);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn deferred_read_between_eager_calls_preserves_serial_effects_and_failure_warning() {
    let source = r#"(do (call "write_file" {"path":"created","content":"kept"})
        (resolve (defer "read_file" {"path":"created"}))
        (call "session_list" {}))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    session
        .submit("client", input("write read and reject direct-only call"))
        .unwrap();
    done(&session);
    assert_eq!(fs::read_to_string(root.join("created")).unwrap(), "kept");
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], true);
    let message = text(&result, "text");
    assert!(
        message.contains("call session_list directly instead"),
        "{message}"
    );
    assert!(message.contains("started=2 completed=2"), "{message}");
    assert!(message.contains("earlier effects may remain"), "{message}");
    let events = session.events();
    let nested: Vec<_> = events
        .iter()
        .filter(|event| matches!(text(event, "type"), "codemode.call" | "codemode.result"))
        .collect();
    assert_eq!(nested.len(), 4);
    assert_eq!(text(nested[0], "type"), "codemode.call");
    assert_eq!(nested[0]["codemode_call"]["call"]["name"], "write_file");
    assert!(nested[0]["codemode_call"].get("deferred").is_none());
    assert_eq!(text(nested[1], "type"), "codemode.result");
    assert_eq!(text(nested[2], "type"), "codemode.call");
    assert_eq!(nested[2]["codemode_call"]["call"]["name"], "read_file");
    assert_eq!(nested[2]["codemode_call"]["deferred"]["stage"], 0);
    assert_eq!(text(nested[3], "type"), "codemode.result");
    assert_eq!(lock(&session.inner).state.open_nested_calls().len(), 0);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn glob_then_read_stages_execute_locally() {
    let source = r#"(let listing (resolve (defer "glob_files" {"pattern": "*.md"}))
     paths (get listing "data" "matches")
     reads (map path paths (defer "read_file" {"path": path}))
     replies (resolve reads)
     (map reply replies (get reply "data" "content")))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("a.md"), "first").unwrap();
    fs::write(root.join("b.md"), "second").unwrap();
    session
        .submit("client", input("run glob then read stages"))
        .unwrap();
    done(&session);
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], false, "{result}");
    let contents: Value = serde_json::from_str(text(&result, "text")).unwrap();
    assert_eq!(contents, json!(["first", "second"]));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn successful_write_then_local_failure_keeps_recorded_success() {
    for tail in [
        r#"(get null "description")"#,
        r#"(do (resolve (defer "read_file" {"path":"kept"})) (get null "description"))"#,
    ] {
        let source =
            format!(r#"(do (call "write_file" {{"path":"kept","content":"once"}}) {tail})"#);
        let script = Script::new(vec![program("outer", &source)]);
        let (root, manager, session) = fixture(&script);
        session
            .submit("client", input("write then inspect"))
            .unwrap();
        done(&session);
        assert_eq!(fs::read_to_string(root.join("kept")).unwrap(), "once");
        let result = outer(&session, "outer");
        assert_eq!(result["failed"], true);
        let message = text(&result, "text");
        assert!(message.contains("earlier effects may remain"));
        let count = if tail.starts_with("(do") { 2 } else { 1 };
        assert!(message.contains(&format!("started={count} completed={count}")));
        let events = session.events();
        assert_eq!(
            events
                .iter()
                .filter(|e| text(e, "type") == "codemode.call"
                    && e["codemode_call"]["call"]["name"] == "write_file")
                .count(),
            1
        );
        assert_eq!(
            events
                .iter()
                .filter(|e| text(e, "type") == "codemode.result")
                .count(),
            if tail.starts_with("(do") { 2 } else { 1 }
        );
        assert!(
            events
                .iter()
                .filter(|e| text(e, "type") == "codemode.result")
                .all(|e| e["codemode_result"]["failed"] == false)
        );
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

/// A nested call journals its admission and its result as two records,
/// each with its own sync, whether it is called or deferred. #761 step
/// 2.3 targets one sync; `bench_server_codemode_call` prints this count.
#[test]
fn a_nested_call_costs_two_syncs() {
    const CALLS: usize = 5;
    let source = r#"(len (list
        (call "read_file" {"path":"file"})
        (call "read_file" {"path":"file"})
        (call "read_file" {"path":"file"})
        (resolve [(defer "read_file" {"path":"file"}) (defer "read_file" {"path":"file"})])))"#;
    let script = Script::new(Vec::new());
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("file"), "x\n").unwrap();
    let outer = ToolCall {
        id: "outer".into(),
        name: "codemode".into(),
        arguments: json!({ "source": source }),
    };
    let (syncs, seq) = {
        let mut owner = lock(&session.inner);
        for (kind, key, payload) in [
            ("turn.start", "turn_start", json!({"id":"syncs"})),
            ("message", "message", json!({"role":"user","text":"go"})),
            (
                "message",
                "message",
                json!({"role":"assistant","tool_calls":[outer]}),
            ),
        ] {
            session
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
        (owner.journal.syncs, owner.state.last_seq)
    };
    let tools = session.toolset();
    let result = session
        .program(
            &tools,
            &outer,
            &tools.specs(),
            &settings_for_test(),
            &AtomicBool::new(false),
        )
        .unwrap();
    assert!(!result.failed, "{}", result.text);
    assert_eq!(result.text, "4");
    assert_eq!(lock(&session.inner).journal.syncs - syncs, 2 * CALLS);
    let mut appended = kinds(&session).split_off(usize::try_from(seq).unwrap());
    // deferred reads overlap, so their records may interleave.
    appended.sort();
    let expected = [vec!["codemode.call"; CALLS], vec!["codemode.result"; CALLS]].concat();
    assert_eq!(appended, expected);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
