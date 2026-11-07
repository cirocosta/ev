use super::*;

/// Runs one program over files holding "old", returning its outer message.
fn run(source: &str, files: &[&str]) -> (std::path::PathBuf, Manager, Arc<Session>, Value) {
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    for file in files {
        fs::write(root.join(file), "old").unwrap();
    }
    session.submit("client", input("run")).unwrap();
    done(&session);
    let result = outer(&session, "outer");
    (root, manager, session, result)
}

fn body(root: &std::path::Path, file: &str) -> String {
    fs::read_to_string(root.join(file)).unwrap()
}

#[test]
fn a_failed_program_names_what_completed_and_what_failed() {
    let source = r#"(do (call "edit_file" {"path":"a","old_string":"old","new_string":"new"})
                         (call "read_file" {"path":"a"})
                         (call "edit_file" {"path":"b","old_string":"absent","new_string":"new"})
                         (call "edit_file" {"path":"c","old_string":"old","new_string":"new"}))"#;
    let (root, manager, _session, result) = run(source, &["a", "b", "c"]);
    assert_eq!(result["failed"], true);
    let message = text(&result, "text");
    assert!(
        message.ends_with(
            "\ncompleted edit_file a\ncompleted read_file a\nfailed edit_file b: old_string was not found"
        ),
        "{message}"
    );
    assert_eq!(body(&root, "a"), "new");
    assert_eq!(body(&root, "c"), "old");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_failed_deferred_read_names_its_call_too() {
    let source = r#"(resolve [(defer "read_file" {"path":"missing"})])"#;
    let (root, manager, _session, result) = run(source, &[]);
    let message = text(&result, "text");
    assert!(
        message.contains("\nfailed read_file missing: "),
        "{message}"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn nested_results(session: &Session) -> Vec<bool> {
    session
        .events()
        .iter()
        .filter(|e| text(e, "type") == "codemode.result")
        .map(|e| e["codemode_result"]["failed"].as_bool().unwrap())
        .collect()
}

#[test]
fn try_call_reports_a_failed_edit_and_continues() {
    let source = r#"(map e [["a" "old"] ["b" "absent"] ["c" "old"]]
        (let r (try-call "edit_file" {"path":(get e 0) "old_string":(get e 1) "new_string":"new"})
          [(get e 0) (get r "ok") (get r "text") (get r "data")]))"#;
    let (root, manager, session, result) = run(source, &["a", "b", "c"]);
    assert_eq!(result["failed"], false, "{result}");
    let value: Value = serde_json::from_str(text(&result, "text")).unwrap();
    assert_eq!(value[0][1], true, "{value}");
    assert!(value[0][2].as_str().unwrap().contains("edited"), "{value}");
    assert_eq!(
        value[1],
        json!(["b", false, "error: b: old_string was not found", null])
    );
    assert_eq!(value[2][1], true, "{value}");
    assert_eq!(
        [body(&root, "a"), body(&root, "b"), body(&root, "c")],
        ["new", "old", "new"]
    );
    // a tolerated failure stays in the journal like any nested call.
    assert_eq!(nested_results(&session), [false, true, false]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_stop_after_tries_rolls_nothing_back_and_names_every_call() {
    let source = r#"(do (try-call "edit_file" {"path":"a","old_string":"old","new_string":"new"})
                         (try-call "edit_file" {"path":"b","old_string":"absent","new_string":"new"})
                         (try-call "edit_file" {"path":"c","old_string":"old","new_string":"new"})
                         (get null "x"))"#;
    let (root, manager, session, result) = run(source, &["a", "b", "c"]);
    assert_eq!(result["failed"], true);
    let message = text(&result, "text");
    assert!(message.contains("started=3 completed=2"), "{message}");
    assert!(
        message.ends_with(
            "\ncompleted edit_file a\nfailed edit_file b: old_string was not found\ncompleted edit_file c"
        ),
        "{message}"
    );
    assert_eq!([body(&root, "a"), body(&root, "c")], ["new", "new"]);
    assert_eq!(nested_results(&session), [false, true, false]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Answers the next approval after `previous`, returning its id.
fn answer(session: &Session, previous: &str, approved: bool) -> String {
    let mut id = String::new();
    wait(|| {
        id = text(&session.info()["approval"], "id").to_owned();
        !id.is_empty() && id != previous
    });
    session
        .decide(
            "client",
            Decision {
                approval: id.clone(),
                approved,
                reason: String::new(),
            },
        )
        .unwrap();
    id
}

#[test]
fn denial_stops_a_try_call_program_and_keeps_earlier_edits() {
    let source = r#"(do (try-call "edit_file" {"path":"a","old_string":"old","new_string":"new"})
                         (try-call "edit_file" {"path":"b","old_string":"old","new_string":"new"})
                         (try-call "edit_file" {"path":"c","old_string":"old","new_string":"new"})
                         "continued")"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    for file in ["a", "b", "c"] {
        fs::write(root.join(file), "old").unwrap();
    }
    ask(&session);
    session.claim("client").unwrap();
    session.submit("client", input("edit")).unwrap();
    let first = answer(&session, "", true);
    answer(&session, &first, false);
    done(&session);
    let result = outer(&session, "outer");
    assert_eq!(result["failed"], true, "{result}");
    let message = text(&result, "text");
    assert!(message.contains("declined"), "{message}");
    assert!(!message.contains("continued"), "{message}");
    assert!(message.contains("started=2 completed=1"), "{message}");
    assert!(message.contains("\ncompleted edit_file a\n"), "{message}");
    assert!(message.contains("\nfailed edit_file b: "), "{message}");
    assert_eq!(
        [body(&root, "a"), body(&root, "b"), body(&root, "c")],
        ["new", "old", "old"]
    );
    assert_eq!(nested_results(&session), [false, true]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn try_call_rejects_tools_whose_failure_can_hide_effects() {
    for tool in ["shell", "session_list", "no_such_tool"] {
        let source = format!(
            r#"(do (try-call "{tool}" {{"action":"run","command":"touch marker"}}) "continued")"#
        );
        let (root, manager, session, result) = run(&source, &[]);
        assert_eq!(result["failed"], true, "{result}");
        let message = text(&result, "text");
        assert!(message.contains("try-call supports only"), "{message}");
        assert!(!root.join("marker").exists());
        assert!(!kinds(&session).iter().any(|k| k == "codemode.call"));
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_shell_poll_keeps_the_warning_and_names_its_shell() {
    let poll = r#"(let id (get (call "shell" {"action":"list"}) "data" 0 "id")
                        r (call "shell" {"action":"poll","id":id,"yield_ms":5000})
                        (json (get r "data" "output")))"#;
    let background = Message {
        role: "assistant".into(),
        tool_calls: vec![ToolCall {
            id: "background".into(),
            name: "shell".into(),
            arguments: json!({"command":"sleep 0.3; echo payload-not-json","yield_ms":1}),
        }],
        ..Default::default()
    };
    let script = Script::new(vec![background, program("poll", poll)]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("run")).unwrap();
    done(&session);
    // the poll took the output: a rerun would see none.
    let polled = text(&outer(&session, "poll"), "text").to_owned();
    assert!(polled.contains("earlier effects may remain"), "{polled}");
    assert!(!polled.contains("nothing to check"), "{polled}");
    // the ledger says which shell, though its id came from a result.
    assert!(polled.contains("\ncompleted shell sh"), "{polled}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_program_edit_is_a_change_of_the_session() {
    let source = r#"(do (try-call "edit_file" {"path":"a","old_string":"old","new_string":"new"})
                         (try-call "edit_file" {"path":"b","old_string":"absent","new_string":"new"})
                         "done")"#;
    let (root, manager, session, result) = run(source, &["a", "b"]);
    assert_eq!(result["failed"], false);
    let changes = session.changes().unwrap();
    let files = changes["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{changes}");
    assert!(text(&files[0], "path").ends_with("/a"), "{changes}");
    assert_eq!(files[0]["added"], 1, "{changes}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_a_resolve_that_returned_counts_as_reading_a_human_save() {
    let plain = || Message {
        role: "assistant".into(),
        text: "ok".into(),
        ..Default::default()
    };
    let write = r#"(call "write_file" {"path":"a","content":"model"})"#;
    let script = Script::new(vec![
        program("before", r#"(call "read_file" {"path":"a"})"#),
        plain(),
        program(
            "failed",
            r#"(resolve [(defer "read_file" {"path":"a"}) (defer "read_file" {"path":"missing"})])"#,
        ),
        program("blind", write),
        program(
            "resolved",
            r#"(resolve [(defer "read_file" {"path":"a"})])"#,
        ),
        program("seen", write),
        plain(),
    ]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("a"), "before\n").unwrap();
    session.submit("client", input("one")).unwrap();
    done(&session);
    let path = root.join("a");
    ev_tools::files::coordination::coordinate(&path, |key| {
        ev_tools::files::atomic_write(&path, "human\n").unwrap();
        ev_tools::files::coordination::human_saved(key);
    })
    .unwrap();
    session.submit("client", input("two")).unwrap();
    wait(|| {
        let ends = session.events();
        let ends = ends.iter().filter(|e| text(e, "type") == "turn.end");
        ends.count() == 2 && text(&session.info(), "status") == "idle"
    });
    assert_eq!(outer(&session, "failed")["failed"], true);
    let blind = outer(&session, "blind");
    assert_eq!(blind["failed"], true, "{}", text(&blind, "text"));
    assert!(text(&blind, "text").contains("native human editor"));
    let seen = outer(&session, "seen");
    assert_eq!(seen["failed"], false, "{}", text(&seen, "text"));
    assert_eq!(body(&root, "a"), "model");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_long_search_path_or_cwd_leaves_its_reason_in_the_ledger() {
    let long = "missing/".repeat(12);
    let source = format!(
        r#"(do (try-call "grep_files" {{"query":"x","path":"{long}"}})
               (call "shell" {{"command":"true","cwd":"{long}"}}))"#
    );
    let script = Script::new(vec![program("outer", &source)]);
    let (root, manager, session) = fixture(&script);
    session.submit("client", input("run")).unwrap();
    done(&session);
    let message = text(&outer(&session, "outer"), "text").to_owned();
    for line in ["failed grep_files ", "failed shell: "] {
        let line = message.lines().find(|l| l.starts_with(line)).unwrap_or("");
        assert!(line.contains("No such file or directory"), "{message}");
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_ledger_marks_a_nonzero_exit_and_shows_no_computed_argument() {
    let source = r#"(do (call "shell" {"command":"touch made; exit 3","id":"stray"})
                         (let c (get (call "read_file" {"path":"secret"}) "data" "content")
                           (call "shell" {"command":(concat "echo " c " > /dev/null")}))
                         (get null "x"))"#;
    let script = Script::new(vec![program("outer", source)]);
    let (root, manager, session) = fixture(&script);
    fs::write(root.join("secret"), "sk-NEVERSEEN").unwrap();
    session.submit("client", input("run")).unwrap();
    done(&session);
    let message = text(&outer(&session, "outer"), "text").to_owned();
    assert!(
        message.ends_with("\nexit 3 shell sh1\ncompleted read_file secret\ncompleted shell sh2"),
        "{message}"
    );
    assert!(!message.contains("sk-NEVERSEEN"), "{message}");
    assert!(!message.contains("successful"), "{message}");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
