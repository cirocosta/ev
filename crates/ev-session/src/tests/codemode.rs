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
    assert!(message.contains("write_file"), "{message}");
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
    assert!(message.contains("earlier effects remain"), "{message}");
    assert!(
        !message.contains("no nested tools were started"),
        "{message}"
    );
    manager.shutdown().unwrap();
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
            !text(&result, "text").contains("earlier effects remain"),
            "{id}: {result}"
        );
    }
    assert!(!kinds(&session).iter().any(|k| k == "codemode.call"));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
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
    assert!(message.contains("earlier effects remain"), "{message}");
    assert!(
        !message.contains("no nested tools were started"),
        "{message}"
    );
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
fn fork_reconciles_copied_reads_without_canceling_or_changing_source() {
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
    assert_eq!(session.events(), source_events);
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
                .end_turn(&mut owner, Usage::default(), Some("interrupted"), true)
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
