use ev_protocol::{
    Child, Entry, Event, Item, Note, State, StepKind, Transcript, Turn, child_id, title,
};

fn load(name: &str) -> Vec<Event> {
    let path = format!("{}/tests/fixtures/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).expect("read fixture");
    text.lines().map(event).collect()
}

fn event(line: &str) -> Event {
    serde_json::from_str(line).expect("decode event")
}

fn events(lines: &[&str]) -> Vec<Event> {
    lines.iter().copied().map(event).collect()
}

fn only_turn(t: &Transcript) -> &Turn {
    let turns: Vec<_> = t.turns().collect();
    assert_eq!(turns.len(), 1, "turns");
    turns[0]
}

#[test]
fn skill_context_is_not_a_user_bubble() {
    let transcript = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-10-19T10:00:01Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":3,"time":"2026-10-19T10:00:01Z","type":"message","message":{"role":"user","text":"SKILL_BODY","skill":"/skills/review/SKILL.md"}}"#,
        r#"{"seq":4,"time":"2026-10-19T10:00:01Z","type":"message","message":{"role":"user","text":"hi"}}"#,
    ]));
    let users: Vec<_> = only_turn(&transcript)
        .items
        .iter()
        .filter_map(|item| match item {
            Item::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(users, ["hi"]);
}

#[test]
fn a_scheduled_message_shows_only_its_instruction() {
    let mut log = events(&[
        r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-10-19T10:00:01Z","type":"turn.start","turn_start":{"id":"t"}}"#,
    ]);
    let instruction = "check the rollout\n\nreport what changed";
    let text = ev_protocol::scheduled_message("schedule", instruction);
    log.push(
        serde_json::from_value(serde_json::json!({
            "seq":3,"time":"2026-10-19T10:00:02Z","type":"message",
            "message":{"role":"user","from":"schedule","text":text}
        }))
        .unwrap(),
    );
    let borrowed = Transcript::from_events(&log);
    let mut owned = Transcript::default();
    for event in log {
        owned.push_owned(Box::new(event));
    }
    for transcript in [&borrowed, &owned] {
        assert!(matches!(
            only_turn(transcript).items.as_slice(),
            [Item::User { text, from: ev_protocol::WorkInput::Schedule, .. }] if text == instruction
        ));
    }
}

fn tools(turn: &Turn) -> Vec<&ev_protocol::ToolCallItem> {
    turn.items
        .iter()
        .filter_map(|item| match item {
            Item::Tool(tool) => Some(tool),
            _ => None,
        })
        .collect()
}

#[test]
fn session_starts_at_its_first_event() {
    let at = |t: &str| chrono::DateTime::parse_from_rfc3339(t).ok();
    let log = events(&[
        r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-10-18T11:00:00Z","type":"input","input":{"id":"i1","text":"go","mode":"queue"}}"#,
    ]);
    let started = Transcript::from_events(&log).state.session.created;
    assert_eq!(started, at("2026-10-18T10:00:00Z"));
    // old logs wrote the start time in the session itself.
    let old = Transcript::from_events(&load("edge")).state.session.created;
    assert_eq!(old, at("2026-10-18T10:00:00+02:00"));
}

#[test]
fn real_logs_fold_without_errors() {
    for name in [
        "approval",
        "interrupted",
        "subagent",
        "shell",
        "facts",
        "tests",
        "plan",
        "question",
        "timed",
        "timed-child",
        "idle",
        "multiturn",
    ] {
        let mut state = State::default();
        for e in load(name) {
            state
                .apply(&e)
                .unwrap_or_else(|err| panic!("{name}: {err}"));
        }
        assert!(state.turn.is_none(), "{name}: turn left open");
        assert!(state.queue().is_empty(), "{name}: queue");
    }
}

#[test]
fn subagent_session_pairs_calls_with_results() {
    let t = Transcript::from_events(&load("subagent"));
    assert_eq!(
        t.state.title,
        "Pick the idle machine of my tailnet with the most CPUs, other than this one, and"
    );
    assert_eq!(
        (t.state.usage.input_tokens, t.state.usage.output_tokens),
        (3475, 103)
    );

    let turn = only_turn(&t);
    let (_, end) = turn.end.as_ref().expect("turn ended");
    assert_eq!(end.status, "done");
    assert_eq!(turn.duration(turn.start).num_seconds(), 12);

    let calls = tools(turn);
    assert_eq!(
        calls
            .iter()
            .map(|c| c.call.name.as_str())
            .collect::<Vec<_>>(),
        ["machines", "subagent"]
    );
    assert!(
        calls.iter().all(|c| c.result.is_some()),
        "every call has a result"
    );
    assert!(calls[0].child.is_none());
    assert_eq!(
        calls[1].child,
        Some(Child {
            session: "5d78c9487205e9d3a984ef650fa028ed".into(),
            machine: "xps".into()
        })
    );
    assert!(matches!(turn.items.first(), Some(Item::User { .. })));
    assert!(
        matches!(turn.items.last(), Some(Item::Assistant { text, .. }) if text.starts_with("Picked **xps**"))
    );
}

#[test]
fn approval_is_paired_with_its_decision() {
    let t = Transcript::from_events(&load("approval"));
    let turn = only_turn(&t);
    let approval = turn.items.iter().find_map(|item| match item {
        Item::Approval {
            approval, decision, ..
        } => Some((approval, decision)),
        _ => None,
    });
    let (approval, decision) = approval.expect("approval item");
    assert_eq!(approval.tool, "subagent");
    assert!(decision.as_ref().is_some_and(|d| d.approved));
}

#[test]
fn interrupted_turn_keeps_its_status() {
    let t = Transcript::from_events(&load("interrupted"));
    let turn = only_turn(&t);
    assert_eq!(
        turn.end.as_ref().map(|(_, end)| end.status.as_str()),
        Some("interrupted")
    );
    assert!(
        tools(turn)[0]
            .result
            .as_ref()
            .is_some_and(|r| r.text.contains("interrupted"))
    );
}

#[test]
fn owned_events_fold_as_borrowed_ones_do() {
    for name in [
        "approval",
        "child",
        "edge",
        "facts",
        "idle",
        "interrupted",
        "multiturn",
        "plan",
        "question",
        "shell",
        "subagent",
        "tests",
        "timed",
        "timed-child",
    ] {
        let mut events = load(name);
        // a duplicate input is refused either way.
        if let Some(input) = events.iter().find(|e| e.input.is_some()).cloned() {
            let seq = events.last().map_or(1, |e| e.seq + 1);
            events.push(Event { seq, ..input });
        }
        let borrowed = Transcript::from_events(&events);
        let mut owned = Transcript::default();
        for e in &events {
            owned.push_owned(Box::new(e.clone()));
        }
        assert_eq!(borrowed.entries, owned.entries, "{name}");
        assert_eq!(borrowed.state.queue(), owned.state.queue(), "{name}");
        assert_eq!(borrowed.state.title, owned.state.title, "{name}");
        assert_eq!(borrowed.state.last_seq, owned.state.last_seq, "{name}");
        assert_eq!(borrowed.reviews, owned.reviews, "{name}");
        assert_eq!(borrowed.voice, owned.voice, "{name}");
    }
}

#[test]
fn edge_cases_are_shown_and_do_not_stop_the_view() {
    let t = Transcript::from_events(&load("edge"));
    let parent = t.state.session.parent.as_ref().expect("parent");
    assert_eq!(parent.machine, "ciros-macbook-air");
    assert_eq!(t.state.title, "first task");
    assert!(
        t.state.closed,
        "the close after an unknown event still applies"
    );

    let turn = only_turn(&t);
    assert!(
        matches!(&turn.items[0], ev_protocol::Item::User { input, .. } if input == "in1"),
        "a user message names the input it delivers"
    );
    let calls = tools(turn);
    assert!(calls[0].result.as_ref().is_some_and(|r| r.failed));
    // a call that names a session and no task continues that child.
    assert_eq!(
        calls[1].child.as_ref().map(|c| c.session.as_str()),
        Some("5d78c9487205")
    );
    assert!(
        turn.items
            .iter()
            .any(|i| matches!(i, Item::Note(Note::Compact { .. })))
    );
    assert!(turn.items.iter().any(|i| matches!(
        i,
        Item::Assistant {
            interrupted: true,
            ..
        }
    )));
    assert_eq!(
        turn.end.as_ref().map(|(_, end)| end.error.as_str()),
        Some("model refused")
    );

    let notes: Vec<_> = t
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Note(note) => Some(note),
            Entry::Setup(_) | Entry::Turn(_) => None,
        })
        .collect();
    assert!(
        matches!(notes[0], Note::Discard { text, reason, input, .. } if text == "second task" && reason == "the server restarted" && input == "in2")
    );
    // a type from a newer server is stepped over without a note.
    assert!(matches!(notes[1], Note::Close { .. }), "{notes:?}");
    assert_eq!(notes.len(), 2);
}

#[test]
fn out_of_order_events_are_refused() {
    let events = load("subagent");
    let mut state = State::default();
    state.apply(&events[0]).unwrap();
    let err = state.apply(&events[2]).unwrap_err();
    assert_eq!(err.message, "event 3 after 1");
    assert_eq!(
        state.last_seq, 1,
        "a refused event leaves the state unchanged"
    );
}

#[test]
fn live_frames_are_ignored() {
    let frame = event(r#"{"time":"2026-10-18T10:00:00Z","type":"ping"}"#);
    let mut t = Transcript::default();
    t.push(&frame);
    assert_eq!(t.entries.len(), 0, "{:?}", t.entries);
    assert_eq!(t.state.last_seq, 0);
}

#[test]
fn child_ids_are_stable() {
    assert_eq!(
        child_id(
            "21df190f70c233c7560ce9e5e2c9aa22",
            "call_c49a4cf2b6254af385dc90c205db296e"
        ),
        "c3a1ab727d7818f46ffd0f3433f2227b"
    );
}

#[test]
fn title_normalization_preserves_edges() {
    for (input, expected) in [
        (String::new(), String::new()),
        (
            " \t\n\r\u{85}\u{a0}\u{1680}\u{2003}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}".into(),
            String::new(),
        ),
        (" a\u{a0}b\u{2003}c\n".into(), "a b c".into()),
        ("a\u{200b}b".into(), "a\u{200b}b".into()),
        (
            format!("{} next", "é".repeat(79)),
            format!("{} ", "é".repeat(79)),
        ),
        (format!("{} next", "🦀".repeat(80)), "🦀".repeat(80)),
        (
            format!("{}e\u{301}", "a".repeat(79)),
            format!("{}e", "a".repeat(79)),
        ),
    ] {
        assert_eq!(title(&input), expected, "{input:?}");
    }
}

#[test]
fn title_matches_join_then_truncate() {
    for word in ["a", "é", "🦀", "e\u{301}", "a\u{200b}b"] {
        for separator in [" ", "\t\n", "\u{85}\u{a0}\u{3000}"] {
            for count in [0, 1, 39, 40, 79, 80, 81, 120] {
                let input = format!(
                    "{separator}{}{separator}",
                    format!("{word}{separator}").repeat(count)
                );
                let joined = input.split_whitespace().collect::<Vec<_>>().join(" ");
                let expected: String = joined.chars().take(80).collect();
                assert_eq!(title(&input), expected, "{input:?}");
            }
        }
    }
}

#[test]
fn a_named_session_wins_over_a_task() {
    let lines = [
        r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"c3a1ab727d7818f46ffd0f3433f2227b","cwd":"/"}}"#,
        r#"{"seq":2,"time":"2026-10-18T10:00:01Z","type":"input","input":{"id":"i","text":"go","mode":"queue"}}"#,
        r#"{"seq":3,"time":"2026-10-18T10:00:01Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":4,"time":"2026-10-18T10:00:02Z","type":"message","message":{"role":"assistant","tool_calls":[{"id":"c","name":"subagent","arguments":{"machine":"xps","session":"5d78c948","task":"and also this"}}]}}"#,
    ];
    let t = Transcript::from_events(&events(&lines));
    let turn = only_turn(&t);
    assert_eq!(
        tools(turn)[0].child.as_ref().map(|c| c.session.as_str()),
        Some("5d78c948")
    );
}

fn subagent_call(arguments: &serde_json::Value) -> Transcript {
    let mut log = events(&[
        r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"parent","cwd":"/"}}"#,
        r#"{"seq":2,"time":"2026-10-18T10:00:01Z","type":"turn.start","turn_start":{"id":"t"}}"#,
    ]);
    log.push(serde_json::from_value(serde_json::json!({
        "seq":3, "time":"2026-10-18T10:00:02Z", "type":"message",
        "message":{"role":"assistant","tool_calls":[{"id":"c","name":"subagent","arguments":arguments}]}
    })).unwrap());
    Transcript::from_events(&log)
}

#[test]
fn subagent_sessions_wait_has_no_child() {
    let t = subagent_call(&serde_json::json!({"sessions":["first", "second"]}));
    assert_eq!(tools(only_turn(&t))[0].child, None);
}

#[test]
fn subagent_bare_wait_has_no_child() {
    let t = subagent_call(&serde_json::json!({}));
    assert_eq!(tools(only_turn(&t))[0].child, None);
}

#[test]
fn subagent_models_has_no_child() {
    let t = subagent_call(&serde_json::json!({"action":"models"}));
    assert_eq!(tools(only_turn(&t))[0].child, None);
}

#[test]
fn subagent_whitespace_task_has_no_child() {
    let t = subagent_call(&serde_json::json!({"task":" \t\n"}));
    assert_eq!(tools(only_turn(&t))[0].child, None);
}

#[test]
fn subagent_rejected_task_has_no_child() {
    for arguments in [
        serde_json::json!({"task":"go", "action":"stop"}),
        serde_json::json!({"task":"go", "sessions":["first"]}),
        serde_json::json!({"task":"go", "sessions":"first"}),
        serde_json::json!({"task":"é".repeat(16385)}),
    ] {
        let t = subagent_call(&arguments);
        assert_eq!(tools(only_turn(&t))[0].child, None);
    }
}

#[test]
fn subagent_spawn_links_before_delegation() {
    for arguments in [
        serde_json::json!({"task":"go"}),
        serde_json::json!({"task":"é".repeat(16384), "sessions":[]}),
    ] {
        let t = subagent_call(&arguments);
        assert_eq!(t.state.delegations().len(), 0);
        assert_eq!(
            tools(only_turn(&t))[0].child.as_ref().unwrap().session,
            child_id("parent", "c")
        );
    }
}

#[test]
fn subagent_stop_keeps_named_prefix() {
    let t = subagent_call(&serde_json::json!({"session":"5d78c948", "action":"stop"}));
    assert_eq!(
        tools(only_turn(&t))[0].child.as_ref().unwrap().session,
        "5d78c948"
    );
}

#[test]
fn an_undecodable_event_is_noted_and_stepped_over() {
    let mut t = Transcript::from_events(&load("subagent")[..3]);
    t.unreadable(4, "missing field `role`".into());
    assert_eq!(t.state.last_seq, 4);
    let turn = only_turn(&t);
    assert!(matches!(&turn.items[0], Item::Note(Note::Error(err)) if err.seq == 4));
}

#[test]
fn tool_results_keep_their_facts() {
    let t = Transcript::from_events(&load("facts"));
    let turn = only_turn(&t);
    let facts: Vec<_> = tools(turn)
        .iter()
        .map(|c| c.result.as_ref().and_then(|r| r.facts.as_deref().cloned()))
        .collect();
    assert!(facts.iter().all(Option::is_some), "{facts:?}");
    let edit = facts[0].as_ref().and_then(|f| f.edit.clone()).unwrap();
    assert_eq!(
        (edit.path.as_str(), edit.added, edit.removed, edit.created),
        ("/tmp/ev-tf-work/hello.txt", 2, 0, true)
    );
    let read = facts[1].as_ref().and_then(|f| f.read.clone()).unwrap();
    assert_eq!((read.start, read.end, read.total), (1, 2, 2));
    let search = facts[4].as_ref().and_then(|f| f.search.clone()).unwrap();
    assert_eq!((search.matches, search.files), (1, 1));
    let shell = facts[5].as_ref().and_then(|f| f.shell.clone()).unwrap();
    assert_eq!((shell.id.as_str(), shell.exit_code), ("sh1", Some(0)));

    // older logs have none, and unknown kinds and fields are ignored.
    let old = Transcript::from_events(&load("shell"));
    assert!(
        old.turns()
            .flat_map(tools)
            .all(|c| c.result.as_ref().is_none_or(|r| r.facts.is_none()))
    );
    let newer: ev_protocol::Message = serde_json::from_str(
        r#"{"role":"tool","facts":{"edit":{"path":"a","added":1,"mode":"x"},"diff":{"hunks":[
        {"old_start":2,"old_lines":1,"new_start":2,"new_lines":1,"lines":["-a","+b"],"x":1}]},
        "blame":{}}}"#,
    )
    .unwrap();
    let facts = newer.facts.unwrap();
    assert_eq!(facts.edit.map(|e| e.added), Some(1));
    let hunk = &facts.diff.unwrap().hunks[0];
    assert_eq!((hunk.old_start, hunk.lines.len()), (2, 2));
    let malformed: ev_protocol::Message =
        serde_json::from_str(r#"{"role":"tool","facts":{"diff":{"hunks":3}}}"#).unwrap();
    assert!(malformed.facts.unwrap().diff.is_none());
}

#[test]
fn tests_facts_decode_tolerantly() {
    let m: ev_protocol::Message = serde_json::from_str(
        r#"{"role":"tool","facts":{"shell":{"id":"sh1","exit_code":1},"tests":{"runner":"go",
        "files":[{"file":"example.com/m","tests":2,"cases":[{"name":"TestA","status":"pass",
        "duration_ms":3},{"name":"TestB","status":"fail","message":"want 2","location":"m_test.go:9",
        "extra":true}]}],"totals":{"tests":2,"passed":1,"failed":1}}}}"#,
    )
    .unwrap();
    let facts = m.facts.unwrap();
    let tests = facts.tests.unwrap();
    assert_eq!(tests.runner, "go");
    assert_eq!((tests.totals.tests, tests.totals.failed), (2, 1));
    let file = &tests.files[0];
    assert_eq!(
        (file.file.as_str(), file.tests, file.failed()),
        ("example.com/m", 2, 1)
    );
    assert_eq!(file.cases[0].duration_ms, 3);
    assert_eq!(file.cases[1].location, "m_test.go:9");
    assert_eq!(facts.shell.unwrap().exit_code, Some(1));

    // a malformed tests fact is dropped and the rest of the facts kept.
    let m: ev_protocol::Message = serde_json::from_str(
        r#"{"role":"tool","facts":{"shell":{"id":"sh1"},"tests":{"files":"x"}}}"#,
    )
    .unwrap();
    let facts = m.facts.unwrap();
    assert!(facts.tests.is_none());
    assert!(facts.shell.is_some());
}

#[test]
fn failed_update_keeps_the_last_successful_plan() {
    let t = Transcript::from_events(&load("goals/plan-failed-update"));
    let plan = only_turn(&t).plan().unwrap();
    assert_eq!(Some(plan), t.state.plan.as_ref());
    assert_eq!(plan.title, "Go module");
    assert_eq!(
        plan.steps
            .iter()
            .map(|step| (step.text.as_str(), step.status.as_str()))
            .collect::<Vec<_>>(),
        [
            ("write module", "done"),
            ("write test", "pending"),
            ("run test", "pending")
        ]
    );
}

#[test]
fn plans_fold_to_the_latest_successful_call() {
    let t = Transcript::from_events(&load("plan"));
    let turn = only_turn(&t);
    assert!(!turn.items.iter().any(|i| matches!(i, Item::Note(_))));
    let plan = turn.plan().expect("the turn has a plan");
    assert_eq!(plan, t.state.plan.as_ref().expect("the session has a plan"));
    assert_eq!(
        (plan.title.as_str(), plan.goal.as_str()),
        ("Go module", "go test passes")
    );
    assert_eq!((plan.done(), plan.steps.len()), (3, 3));
    assert!(plan.current().is_none());
    let names: Vec<_> = tools(turn)
        .iter()
        .filter(|c| c.is_plan())
        .map(|c| c.call.id.as_str())
        .collect();
    assert_eq!(names, ["p1", "p2", "p3", "p4"]);
}

#[test]
fn a_done_turn_finishes_only_its_own_in_progress_plan_step() {
    for status in ["done", "interrupted"] {
        let mut records = load("plan");
        records.drain(13..16);
        let end = records.last_mut().unwrap();
        end.seq = 14;
        end.turn_end.as_mut().unwrap().status = status.into();
        records[11]
            .message
            .as_mut()
            .unwrap()
            .facts
            .as_mut()
            .unwrap()
            .plan
            .as_mut()
            .unwrap()
            .steps[1]
            .status = "pending".into();
        let transcript = Transcript::from_events(&records);
        let plan = only_turn(&transcript).plan().unwrap();
        assert_eq!(Some(plan), transcript.state.plan.as_ref());
        assert_eq!(plan.steps[1].status, "pending");
        assert_eq!(
            plan.steps[2].status,
            if status == "done" {
                "done"
            } else {
                "in_progress"
            }
        );
        if status == "interrupted" {
            records.extend(events(&[
                r#"{"seq":15,"time":"2026-10-18T22:01:00+02:00","type":"turn.start","turn_start":{"id":"t2"}}"#,
                r#"{"seq":16,"time":"2026-10-18T22:01:01+02:00","type":"turn.end","turn_end":{"id":"t2","status":"done"}}"#,
            ]));
            let later = Transcript::from_events(&records);
            assert_eq!(later.state.plan.as_ref(), Some(plan));
            assert!(later.turns().last().unwrap().plan().is_none());
        }
    }
}

#[test]
fn a_plan_names_its_current_step() {
    let mut plan = ev_protocol::Plan::default();
    for (text, status) in [("a", "done"), ("b", "pending"), ("c", "in_progress")] {
        plan.steps.push(ev_protocol::Step {
            text: text.into(),
            status: status.into(),
        });
    }
    assert_eq!(plan.current().map(|s| s.text.as_str()), Some("c"));
    plan.steps[2].status = "pending".into();
    assert_eq!(plan.current().map(|s| s.text.as_str()), Some("b"));
    assert_eq!(plan.done(), 1);
}

#[test]
fn questions_pair_with_their_answers() {
    let events = load("question");
    let t = Transcript::from_events(&events);
    let turns: Vec<_> = t.turns().collect();
    assert_eq!(turns.len(), 2, "turns");
    let questions: Vec<_> = turns
        .iter()
        .flat_map(|turn| &turn.items)
        .filter_map(|item| match item {
            Item::Question {
                question, answer, ..
            } => Some((question, answer)),
            _ => None,
        })
        .collect();
    assert_eq!(questions.len(), 2);
    let (asked, answer) = questions[0];
    assert_eq!(asked.questions.len(), 2);
    assert_eq!(asked.questions[0].hint, "The app has no front end yet.");
    assert!(asked.questions[1].multiple);
    let answer = answer.as_ref().expect("answered");
    assert_eq!(answer.answers[1].options, [0, 2]);
    assert_eq!(answer.answers[1].text, "keep it small");
    assert_eq!(
        asked.questions[1].describe(&answer.answers[1]),
        "Theme, Notifications, keep it small"
    );
    let withdrawn = questions[1].1.as_ref().expect("withdrawn");
    assert_eq!(withdrawn.answers, []);
    assert_eq!(withdrawn.reason, "withdrawn");
    assert!(t.state.question.is_none());

    // a question waits until its answer.
    let mut state = State::default();
    for e in &events[..6] {
        state.apply(e).expect("fold");
    }
    assert_eq!(state.question.as_ref().map(|q| q.id.as_str()), Some("q1"));
}

#[test]
fn an_answer_that_does_not_fit_is_refused() {
    let mut events = load("question");
    events.truncate(7);
    events[6].answer.as_mut().expect("answer").answers.pop();
    let mut state = State::default();
    for e in &events[..6] {
        state.apply(e).expect("fold");
    }
    assert!(
        state.apply(&events[6]).is_err(),
        "one reply for two questions"
    );
    assert!(state.question.is_some());
}

#[test]
fn a_call_without_cache_facts_reads_as_unknown_not_as_zero() {
    use ev_protocol::model::{Breakpoints, CacheReported};
    // a journal from before a call recorded them: its calls counted
    // cached input, and still say nothing of what was reported.
    let legacy = Transcript::from_events(&load("timed"));
    let calls: Vec<_> = only_turn(&legacy)
        .calls
        .iter()
        .filter_map(|c| c.call)
        .collect();
    assert_eq!(calls.len(), 5);
    assert!(calls.iter().any(|c| c.usage.cached_input_tokens > 0));
    for call in &calls {
        assert_eq!(call.cache_reported, None);
        assert_eq!(call.images_left_out, None);
        assert_eq!(call.cache_breakpoints, None);
        assert_eq!(call.record_end, None);
    }
    // a reported zero and a missing count hold the same usage; the
    // record tells them apart, and reads a newer server's mode.
    let call = |facts: &str| {
        let line = format!(
            r#"{{"seq":1,"time":"2026-11-02T10:00:00Z","type":"message","message":{{"role":"assistant","text":"t","call":{{"start":"2026-11-02T10:00:00Z","usage":{{"input_tokens":5,"output_tokens":1}}{facts}}}}}}}"#
        );
        event(&line).message.unwrap().call.unwrap()
    };
    let unknown = call("");
    let zero = call(
        r#","cache_reported":{"read":true,"write":false},"images_left_out":0,"cache_breakpoints":"marked","record_end":0"#,
    );
    let absent = call(
        r#","cache_reported":{"read":false,"write":false},"images_left_out":4,"cache_breakpoints":"later","record_end":7"#,
    );
    assert_eq!(unknown.usage, zero.usage);
    assert_eq!(zero.usage, absent.usage);
    assert_eq!(unknown.cache_reported, None);
    assert_eq!(
        zero.cache_reported,
        Some(CacheReported {
            read: true,
            write: false
        })
    );
    assert_eq!(absent.cache_reported, Some(CacheReported::default()));
    assert_eq!(
        (zero.images_left_out, absent.images_left_out),
        (Some(0), Some(4))
    );
    assert_eq!(
        (zero.cache_breakpoints, absent.cache_breakpoints),
        (Some(Breakpoints::Marked), Some(Breakpoints::Other))
    );
    assert_eq!((zero.record_end, absent.record_end), (Some(0), Some(7)));
    // a call that says nothing writes nothing, as before.
    let written = serde_json::to_string(&unknown).unwrap();
    for field in [
        "cache_reported",
        "images_left_out",
        "cache_breakpoints",
        "record_end",
    ] {
        assert!(!written.contains(field), "{written}");
    }
    let written = serde_json::to_value(zero).unwrap();
    assert_eq!(written["cache_reported"]["read"], true);
    assert_eq!(written["images_left_out"], 0);
}

#[test]
fn timed_steps_come_from_recorded_calls_and_runs() {
    use StepKind::{Model, Tool};
    let t = Transcript::from_events(&load("timed"));
    let turn = only_turn(&t);
    assert_eq!(turn.calls.len(), 5, "one per assistant message");
    assert!(turn.calls.iter().all(|c| c.call.is_some()));
    let usage = t.state.usage;
    assert_eq!(
        (usage.input_tokens, usage.cached_input_tokens),
        (5936, 2304)
    );

    let steps = turn.steps(turn.start);
    let kinds: Vec<_> = steps.iter().map(|s| s.kind).collect();
    assert_eq!(
        kinds,
        [Model, Tool, Model, Tool, Model, Tool, Model, Tool, Model]
    );
    let model = &steps[0];
    assert_eq!(model.ms(), 3347);
    assert_eq!(model.call.map(|c| c.first_output_ms), Some(3054));
    let sleep = &steps[3];
    assert_eq!(sleep.ms(), 2035);
    let subagent = &steps[7];
    assert!(
        matches!(&turn.items[subagent.item.unwrap()], Item::Tool(t) if t.call.name == "subagent")
    );
    assert_eq!(subagent.ms(), 4231);
    for pair in steps.windows(2) {
        assert!(
            pair[0].end <= pair[1].start,
            "sequential steps do not overlap"
        );
    }
}

#[test]
fn old_steps_are_inferred_with_approvals_as_waits() {
    let t = Transcript::from_events(&load("idle"));
    let turn = t.turns().next().unwrap();
    let steps: Vec<_> = turn
        .steps(turn.start)
        .iter()
        .map(|s| (s.kind, s.ms(), s.item))
        .collect();
    assert_eq!(
        steps,
        [
            (StepKind::Model, 4000, Some(1)),
            (StepKind::Approval, 6000, Some(2)),
            (StepKind::Tool, 20_000, Some(1)),
            (StepKind::Model, 2000, Some(3)),
        ]
    );
}

#[test]
fn delayed_approval_preserves_inferred_work_on_both_sides() {
    let t = Transcript::from_events(&load("approval"));
    let turn = only_turn(&t);
    let steps = turn.steps(turn.start);
    let times: Vec<_> = steps.iter().map(|step| (step.kind, step.ms())).collect();
    assert_eq!(
        times,
        [
            (StepKind::Model, 2323),
            (StepKind::Tool, 2943),
            (StepKind::Approval, 15),
            (StepKind::Tool, 2740),
            (StepKind::Model, 1839),
        ]
    );
    assert!(steps.windows(2).all(|pair| pair[0].end == pair[1].start));
}

#[test]
fn delayed_approval_preserves_queue_time_before_a_measured_run() {
    let mut events = load("idle");
    events[5].time += chrono::Duration::seconds(2);
    events[7].message.as_mut().unwrap().run = Some(ev_protocol::Run {
        start: events[6].time + chrono::Duration::seconds(1),
        duration_ms: 19_000,
    });
    let t = Transcript::from_events(&events);
    let turn = t.turns().next().unwrap();
    let steps: Vec<_> = turn
        .steps(turn.start)
        .into_iter()
        .map(|s| (s.kind, s.ms()))
        .collect();
    assert_eq!(
        steps,
        [
            (StepKind::Model, 4000),
            (StepKind::Queued, 2000),
            (StepKind::Approval, 4000),
            (StepKind::Queued, 1000),
            (StepKind::Tool, 19_000),
            (StepKind::Model, 2000),
        ]
    );
}

#[test]
fn calls_of_one_message_run_one_after_another() {
    let t = Transcript::from_events(&load("facts"));
    let turn = only_turn(&t);
    let tools: Vec<_> = turn
        .steps(turn.start)
        .into_iter()
        .filter(|s| s.kind == StepKind::Tool)
        .collect();
    assert!(tools.len() > 1);
    for pair in tools.windows(2) {
        assert!(pair[0].end <= pair[1].start, "{pair:?}");
    }
}

/// A session recorded while an agent fixed a small Go module: a steer
/// during the first turn, input queued behind it, and an effort switch
/// between turns.
#[test]
fn multiturn_session_delivers_steer_and_queue_where_they_ran() {
    let t = Transcript::from_events(&load("multiturn"));
    let turns: Vec<_> = t.turns().collect();
    assert_eq!(turns.len(), 3, "turns");
    assert!(turns.iter().all(|turn| {
        turn.end
            .as_ref()
            .is_some_and(|(_, end)| end.status == "done")
    }));

    let users = |turn: &Turn| -> Vec<String> {
        turn.items
            .iter()
            .filter_map(|item| match item {
                Item::User { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    };
    // the steer joins the first turn after its prompt; the input queued
    // during that turn opens the next one.
    let first = users(turns[0]);
    assert_eq!(first.len(), 2, "{first:?}");
    assert!(first[1].starts_with("Also show me the line"), "{first:?}");
    assert!(users(turns[1])[0].starts_with("Now fix Count"));

    let names =
        |turn: &Turn| -> Vec<String> { tools(turn).iter().map(|c| c.call.name.clone()).collect() };
    assert_eq!(names(turns[0]), ["shell", "shell", "shell"]);
    assert_eq!(names(turns[1]), ["edit_file", "shell"]);
    assert_eq!(
        names(turns[2]),
        ["read_file", "read_file", "edit_file", "edit_file", "shell"]
    );
    let test_run = tools(turns[0])[1]
        .result
        .as_ref()
        .and_then(|r| r.facts.clone());
    let exit = test_run.and_then(|f| f.shell).and_then(|s| s.exit_code);
    assert_eq!(exit, Some(1), "the failing test run");

    let s = &t.state;
    assert_eq!(
        (
            s.session.settings.model.as_str(),
            s.session.settings.effort.as_str()
        ),
        ("gpt-6.1-sol", "medium")
    );
    assert_eq!((s.usage.input_tokens, s.usage.output_tokens), (33152, 1078));
    assert!(s.closed);
}

#[test]
fn answers_keep_their_marks() {
    let events = [
        event(
            r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s1","cwd":"/tmp","created":"2026-10-19T10:00:00Z","settings":{"model":"m","effort":"low"}}}"#,
        ),
        event(
            r#"{"seq":2,"time":"2026-10-19T10:00:00Z","type":"turn.start","turn_start":{"id":"t1"}}"#,
        ),
        event(
            r#"{"seq":3,"time":"2026-10-19T10:00:01Z","type":"message","message":{"role":"assistant","text":"It [failed](ev:ref/sh1).","marks":[{"kind":"ref","src":[3,23],"text":[4,10],"ref":"sh1","calls":["c1"]},{"kind":"unsure","src":[0,1],"text":[0,1],"invalid":"unsupported kind"}]}}"#,
        ),
        event(
            r#"{"seq":4,"time":"2026-10-19T10:00:02Z","type":"message","message":{"role":"assistant","text":"x","marks":"oops"}}"#,
        ),
    ];
    let t = Transcript::from_events(&events);
    let marks: Vec<_> = only_turn(&t)
        .items
        .iter()
        .filter_map(|i| match i {
            Item::Assistant { marks, .. } => Some(marks),
            _ => None,
        })
        .collect();
    assert_eq!(
        marks.len(),
        2,
        "both answers land, the malformed one without marks"
    );
    assert_eq!(marks[0][0].call(), Some("c1"));
    assert_eq!(marks[0][1].call(), None);
    assert!(marks[0].iter().all(ev_protocol::Mark::is_ev));
    assert_eq!(marks[1].len(), 0);
}

#[test]
fn inputs_keep_their_reviews() {
    let events = events(&[
        r#"{"seq":1,"time":"2026-10-19T00:00:00Z","type":"session","session":{"id":"s","cwd":"/w","settings":{"model":"m"}}}"#,
        r#"{"seq":2,"time":"2026-10-19T00:00:01Z","type":"input","input":{"id":"a","text":"Review: 1 comment","mode":"queue","review":{"summary":"s","comments":[{"kind":"diff","anchor":"diff:c1:2-3","comment":"why","extra":1}]}}}"#,
        r#"{"seq":3,"time":"2026-10-19T00:00:02Z","type":"input","input":{"id":"b","text":"plain","mode":"queue","review":{"comments":7}}}"#,
    ]);
    let t = Transcript::from_events(&events);
    assert_eq!(t.reviews.len(), 1, "a malformed review is dropped");
    let (input, review) = &t.reviews[0];
    assert_eq!((input.as_str(), review.summary.as_str()), ("a", "s"));
    assert_eq!(review.comments[0].anchor, "diff:c1:2-3");
}

#[test]
fn meta_edits_fold_one_field_at_a_time() {
    let events = vec![
        event(
            r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s1","cwd":"/tmp"}}"#,
        ),
        event(
            r#"{"seq":2,"time":"2026-10-19T10:00:01Z","type":"input","input":{"id":"i","text":"fix it","mode":"queue"}}"#,
        ),
        event(
            r#"{"seq":3,"time":"2026-10-19T10:00:02Z","type":"meta","meta":{"title":"Mine","description":"For tabs.","client":"view"}}"#,
        ),
        event(r#"{"seq":4,"time":"2026-10-19T10:00:03Z","type":"meta","meta":{"title":""}}"#),
        event(r#"{"seq":5,"time":"2026-10-19T10:00:04Z","type":"meta","meta":{}}"#),
    ]
    .into_boxed_slice();
    let t = Transcript::from_events(&events[..3]);
    let meta = &t.state.meta;
    assert_eq!(meta.title.as_ref().map(|e| e.text.as_str()), Some("Mine"));
    assert_eq!(meta.title.as_ref().map(|e| e.client.as_str()), Some("view"));
    let t = Transcript::from_events(&events);
    assert_eq!(t.state.title, "fix it");
    assert!(t.state.meta.title.is_none());
    assert_eq!(
        t.state.meta.description.as_ref().map(|e| e.text.as_str()),
        Some("For tabs.")
    );
    // an empty change is refused and noted.
    assert!(t.entries.iter().any(|e| matches!(e, Entry::Note(_))));
    assert_eq!(t.state.last_seq, 5);
}

#[test]
fn a_journal_of_a_build_with_a_memory_still_folds() {
    let lines = [
        r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w","settings":{"model":"m"}}}"#,
        r#"{"seq":2,"time":"2026-10-19T10:00:01Z","type":"input","input":{"id":"i","text":"hi","mode":"queue"}}"#,
        r#"{"seq":3,"time":"2026-10-19T10:00:01Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":4,"time":"2026-10-19T10:00:01Z","type":"message","message":{"role":"user","text":"[ev memory] Notes kept from earlier work.","memory":{"facts":[{"id":"m0123456789","level":"machine","text":"x"}]}}}"#,
        r#"{"seq":5,"time":"2026-10-19T10:00:01Z","type":"message","message":{"role":"user","text":"hi","input":"i"}}"#,
        r#"{"seq":6,"time":"2026-10-19T10:00:02Z","type":"memory","memory":{"id":"m0123456789","level":"session","scope":"s","text":"y","change":"add"}}"#,
    ];
    let t = Transcript::from_events(&events(&lines));
    let users: Vec<_> = only_turn(&t)
        .items
        .iter()
        .filter_map(|item| match item {
            Item::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    // the record and the fields are unknown now, and the text is text.
    assert_eq!(t.state.last_seq, 6);
    assert_eq!(users, ["[ev memory] Notes kept from earlier work.", "hi"]);
}

/// A voice attachment: start and end bracket it, final lines become
/// notes between turns or inside the running turn, and a delegated input
/// keeps what the voice asked for.
#[test]
fn voice_lines_and_delegations_fold_into_the_transcript() {
    let t = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-10-19T10:00:01Z","type":"voice","voice":{"action":"start","by":"ev-view-1"}}"#,
        r#"{"seq":3,"time":"2026-10-19T10:00:02Z","type":"voice","voice":{"action":"utterance","role":"user","text":"run the tests"}}"#,
        r#"{"seq":4,"time":"2026-10-19T10:00:03Z","type":"input","input":{"id":"in1","text":"Live voice delegation context (voice request d1, revision 1). Run the tests.","mode":"steer","voice":{"request":"d1","human":"run the tests","revision":1}}}"#,
        r#"{"seq":5,"time":"2026-10-19T10:00:04Z","type":"turn.start","turn_start":{"id":"t1"}}"#,
        r#"{"seq":6,"time":"2026-10-19T10:00:04Z","type":"message","message":{"role":"user","text":"Live voice delegation context (voice request d1, revision 1). Run the tests.","input":"in1"}}"#,
        r#"{"seq":7,"time":"2026-10-19T10:00:05Z","type":"voice","voice":{"action":"utterance","role":"assistant","text":"On it."}}"#,
        r#"{"seq":8,"time":"2026-10-19T10:00:06Z","type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#,
        r#"{"seq":9,"time":"2026-10-19T10:00:07Z","type":"voice","voice":{"action":"end"}}"#,
        r#"{"seq":10,"time":"2026-10-19T10:00:08Z","type":"voice","voice":"malformed"}"#,
        r#"{"seq":11,"time":"2026-10-19T10:00:09Z","type":"turn.start","turn_start":{"id":"t2"}}"#,
        r#"{"seq":12,"time":"2026-10-19T10:00:09Z","type":"message","message":{"role":"user","text":"Voice discussion context (transcripts may be inaccurate; ...):\nuser: run the tests\n","voice":true}}"#,
        r#"{"seq":13,"time":"2026-10-19T10:00:10Z","type":"turn.end","turn_end":{"id":"t2","status":"done"}}"#,
    ]));
    assert_eq!(
        t.state.title, "run the tests",
        "a voice input titles by its words"
    );
    let notes: Vec<&ev_protocol::Voice> = t
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Note(Note::Voice { voice, pending, .. }) => {
                assert!(!pending);
                Some(voice)
            }
            _ => None,
        })
        .collect();
    let actions: Vec<_> = notes.iter().map(|v| v.action.as_str()).collect();
    assert_eq!(actions, ["start", "utterance", "end"]);
    assert_eq!(notes[0].by, "ev-view-1");
    assert_eq!(
        (notes[1].role.as_str(), notes[1].text.as_str()),
        ("user", "run the tests")
    );
    assert!(
        matches!(
            &t.entries[1],
            Entry::Note(Note::Voice {
                delegated: true,
                ..
            })
        ),
        "the message it became shows it"
    );
    assert!(
        matches!(t.entries.iter().rfind(|e| matches!(e, Entry::Note(Note::Voice { .. }))),
            Some(Entry::Note(Note::Voice { lasted: Some(lasted), .. })) if lasted.num_seconds() == 6)
    );
    let turns: Vec<_> = t.turns().collect();
    assert!(
        turns[1].items.is_empty(),
        "the discussion context is not a prompt"
    );
    let turn = turns[0];
    assert!(
        matches!(&turn.items[0], Item::User { text, .. } if text == "run the tests"),
        "a voice input reads as what the person said"
    );
    assert!(matches!(&turn.items[1],
        Item::Note(Note::Voice { voice, .. }) if voice.role == "assistant" && voice.text == "On it."));
    let delegation = &t.voice["in1"];
    assert_eq!(
        (delegation.request.as_str(), delegation.revision),
        ("d1", 1)
    );
    assert_eq!(delegation.human, "run the tests");
    assert!(
        t.entries
            .iter()
            .all(|e| !matches!(e, Entry::Note(Note::Error(_)))),
        "a malformed voice event folds as nothing"
    );
}

/// A voice that ends and starts again with nothing between reads as one
/// attachment.
#[test]
fn a_restarted_voice_reads_as_one() {
    let t = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-10-19T10:00:01Z","type":"voice","voice":{"action":"start"}}"#,
        r#"{"seq":3,"time":"2026-10-19T10:00:02Z","type":"voice","voice":{"action":"utterance","role":"user","text":"hi"}}"#,
        r#"{"seq":4,"time":"2026-10-19T10:00:03Z","type":"voice","voice":{"action":"end"}}"#,
        r#"{"seq":5,"time":"2026-10-19T10:00:04Z","type":"voice","voice":{"action":"start"}}"#,
        r#"{"seq":6,"time":"2026-10-19T10:00:05Z","type":"voice","voice":{"action":"end"}}"#,
    ]));
    let actions: Vec<_> = t
        .entries
        .iter()
        .filter_map(|e| match e {
            Entry::Note(Note::Voice { voice, .. }) => Some(voice.action.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(actions, ["start", "utterance", "end"]);
}

/// A line heard from the voice shows at once, and the utterance the log
/// records for it takes its place instead of showing twice.
#[test]
fn a_spoken_line_waits_for_its_utterance() {
    let mut t = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
    ]));
    let now = "2026-10-19T10:00:01Z".parse().unwrap();
    t.spoken(now, "user", " hello there ");
    t.spoken(now, "assistant", "Hi.");
    let pending = |t: &Transcript| {
        t.entries
            .iter()
            .filter(|e| matches!(e, Entry::Note(Note::Voice { pending: true, .. })))
            .count()
    };
    assert_eq!(pending(&t), 2);
    t.push(&event(
        r#"{"seq":2,"time":"2026-10-19T10:00:02Z","type":"voice","voice":{"action":"utterance","role":"user","text":"hello there"}}"#,
    ));
    assert_eq!(
        t.entries.len(),
        2,
        "the utterance took the pending line's place"
    );
    assert_eq!(pending(&t), 1);
    t.push(&event(
        r#"{"seq":3,"time":"2026-10-19T10:00:03Z","type":"voice","voice":{"action":"utterance","role":"assistant","text":"Something else."}}"#,
    ));
    assert_eq!(t.entries.len(), 3, "an utterance nobody heard is added");
    assert_eq!(pending(&t), 1);
    // the voice reports a line the log already recorded: it shows once.
    t.spoken(
        "2026-10-19T10:00:04Z".parse().unwrap(),
        "assistant",
        "Something else.",
    );
    assert_eq!(
        t.entries.len(),
        3,
        "a line the log recorded first shows once"
    );
}

#[test]
fn settings_switch_the_provider() {
    let t = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-19T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w","settings":{"model":"m"}}}"#,
        r#"{"seq":2,"time":"2026-10-19T10:00:01Z","type":"settings","settings":{"provider":"claude","model":"default"}}"#,
        r#"{"seq":3,"time":"2026-10-19T10:00:02Z","type":"settings","settings":{"model":"opus"}}"#,
    ]));
    let settings = &t.state.session.settings;
    assert_eq!(
        (settings.provider.as_str(), settings.model.as_str()),
        ("claude", "opus")
    );
}

#[test]
fn fork_boundaries_preserve_message_event_sequences_in_both_fold_paths() {
    let log = load("multiturn");
    let borrowed = Transcript::from_events(&log);
    let mut owned = Transcript::default();
    for e in &log {
        owned.push_owned(Box::new(e.clone()));
    }
    assert_eq!(borrowed.entries, owned.entries);
    let mut checked = 0;
    for item in borrowed.turns().flat_map(|t| &t.items) {
        let (seq, text, role) = match item {
            Item::User { seq, text, .. } => (*seq, text, "user"),
            Item::Assistant { seq, text, .. } => (*seq, text, "assistant"),
            _ => continue,
        };
        let source = log
            .iter()
            .find(|e| e.seq == seq)
            .expect("exact persisted sequence");
        let message = source.message.as_ref().unwrap();
        assert_eq!(message.role, role);
        assert_eq!(&message.text, text);
        checked += 1;
    }
    assert!(checked > 1);
}

#[test]
fn fork_provenance_is_separate_from_subagent_parent_and_optional_on_old_logs() {
    let log = load("multiturn");
    assert!(Transcript::from_events(&log).state.session.fork.is_none());
    let header = event(
        r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"0123456789abcdef0123456789abcdef","cwd":"/w","fork":{"session":"source","seq":987654321}}}"#,
    );
    let state = Transcript::from_events(&[header]).state;
    let fork = state.session.fork.unwrap();
    assert_eq!(fork.session, "source");
    assert_eq!(fork.seq, 987_654_321);
    assert!(state.session.parent.is_none());
    assert_eq!(state.session.cwd, "/w");
}

#[test]
fn a_fork_hides_subagent_results_its_source_delivered() {
    let header = |fork: &str| {
        format!(
            r#"{{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{{"id":"0123456789abcdef0123456789abcdef","cwd":"/w"{fork}}}}}"#
        )
    };
    let rest = [
        r#"{"seq":2,"time":"2026-10-18T10:00:01Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":3,"time":"2026-10-18T10:00:02Z","type":"message","message":{"role":"user","text":"Subagent c on this machine (done):\nout","delegation":"c"}}"#,
        r#"{"seq":4,"time":"2026-10-18T10:00:03Z","type":"message","message":{"role":"user","text":"next"}}"#,
    ];
    let fork = header(r#","fork":{"session":"source","seq":3}"#);
    let t = Transcript::from_events(&events(&[&[fork.as_str()][..], &rest[..]].concat()));
    let users: Vec<_> = only_turn(&t)
        .items
        .iter()
        .filter_map(|i| match i {
            Item::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(users, ["next"]);
    assert_eq!(t.state.last_seq, 4);
    // a session that is not a fork owns every result it holds.
    let plain = header("");
    let mut state = State::default();
    let refused = events(&[&[plain.as_str()][..], &rest[..]].concat())
        .iter()
        .any(|e| state.apply(e).is_err());
    assert!(refused);
}

#[test]
fn compaction_pause_replays_and_clears_only_on_accepted_input() {
    let log = events(&[
        r#"{"time":"2026-10-18T12:00:00Z","seq":1,"type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":2,"type":"turn.start","turn_start":{"id":"failed-turn"}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":3,"type":"input","input":{"id":"waiting","text":"keep queued","mode":"steer"}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":4,"type":"turn.end","turn_end":{"id":"failed-turn","status":"error","reason":"compaction","error":"timeout"}}"#,
    ]);
    let mut transcript = Transcript::from_events(&log);
    assert_eq!(
        transcript.state.compaction_paused.as_deref(),
        Some("failed-turn")
    );
    assert!(transcript.state.seen("waiting"));
    let input = event(
        r#"{"time":"2026-10-18T12:00:00Z","seq":5,"type":"input","input":{"id":"failed-turn","resume":"failed-turn","text":"Continue from where you stopped.","mode":"steer"}}"#,
    );
    transcript.push(&input);
    assert!(transcript.state.compaction_paused.is_none());
    assert!(transcript.state.seen("waiting"));
    assert!(transcript.state.seen("failed-turn"));
}

/// A compaction after a provider or model switch can start before the
/// previous one: the native checkpoint gave way to the whole log.
#[test]
fn compaction_may_restart_before_a_native_checkpoint() {
    let log = events(&[
        r#"{"time":"2026-10-18T12:00:00Z","seq":1,"type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":2,"type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":3,"type":"message","message":{"role":"user","text":"one"}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":4,"type":"message","message":{"role":"assistant","text":"two"}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":5,"type":"message","message":{"role":"user","text":"three"}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":6,"type":"compact","compact":{"summary":"","start":2,"replay":{"provider":"codex","model":"gpt-6.1-sol","items":[{"type":"compaction","encrypted_content":"cipher"}]}}}"#,
        r#"{"time":"2026-10-18T12:00:00Z","seq":7,"type":"compact","compact":{"summary":"Earlier context.","start":1}}"#,
    ]);
    let mut state = State::default();
    for e in &log {
        state.apply(e).expect("fold");
    }
    assert_eq!(state.compact.start, 1);
    assert_eq!(state.compact.summary, "Earlier context.");
}

/// A newer server may write event types and fields this client does not
/// know: they decode, fold and draw nothing, and the log reads on.
#[test]
fn unknown_event_types_and_fields_fold_as_nothing() {
    let transcript = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-21T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"},"future":1}"#,
        r#"{"seq":2,"time":"2026-10-21T10:00:00Z","type":"future.thing","future_thing":{"weight":3}}"#,
        r#"{"seq":3,"time":"2026-10-21T10:00:01Z","type":"input","input":{"id":"i","text":"hi","mode":"steer","shade":"blue"}}"#,
        r#"{"seq":4,"time":"2026-10-21T10:00:01Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":5,"time":"2026-10-21T10:00:01Z","type":"future.thing","future_thing":{}}"#,
        r#"{"seq":6,"time":"2026-10-21T10:00:01Z","type":"message","message":{"role":"user","text":"hi","input":"i","tone":"warm"}}"#,
        r#"{"seq":7,"time":"2026-10-21T10:00:02Z","type":"message","message":{"role":"assistant","text":"hello"}}"#,
        r#"{"seq":8,"time":"2026-10-21T10:00:02Z","type":"turn.end","turn_end":{"id":"t","status":"done","why":"x"}}"#,
    ]));
    assert_eq!(transcript.state.last_seq, 8);
    let turn = only_turn(&transcript);
    assert!(turn.end.is_some());
    assert_eq!(turn.items.len(), 2, "{:?}", turn.items);
}

#[test]
fn codemode_calls_show_after_their_parent_without_a_model_response() {
    let t = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-24T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-10-24T10:00:01Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":3,"time":"2026-10-24T10:00:01Z","type":"message","message":{"role":"user","text":"sum"}}"#,
        r#"{"seq":4,"time":"2026-10-24T10:00:02Z","type":"message","message":{"role":"assistant","tool_calls":[{"id":"outer","name":"codemode","arguments":{"source":"(call \"shell\" (object))"}}]}}"#,
        r#"{"seq":5,"time":"2026-10-24T10:00:03Z","type":"codemode.call","codemode_call":{"parent":"outer","call":{"id":"n1","name":"shell","arguments":{"action":"run","command":"seq 3"}}}}"#,
        r#"{"seq":6,"time":"2026-10-24T10:00:04Z","type":"codemode.result","codemode_result":{"parent":"outer","call":"n1","text":"{\"id\":\"sh1\",\"running\":false,\"exit_code\":0,\"output\":\"1\\n2\\n3\\n\"}","facts":{"shell":{"id":"sh1","running":false,"exit_code":0}},"run":{"start":"2026-10-24T10:00:03Z","duration_ms":12}}}"#,
        r#"{"seq":7,"time":"2026-10-24T10:00:05Z","type":"message","message":{"role":"tool","tool_call_id":"outer","text":"6"}}"#,
        r#"{"seq":8,"time":"2026-10-24T10:00:06Z","type":"message","message":{"role":"assistant","text":"6"}}"#,
        r#"{"seq":9,"time":"2026-10-24T10:00:06Z","type":"turn.end","turn_end":{"id":"t","status":"done"}}"#,
    ]));
    let turn = only_turn(&t);
    let calls = tools(turn);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].call.name, "codemode");
    let outer = turn
        .items
        .iter()
        .position(|i| matches!(i, Item::Tool(t) if t.call.id == "outer"))
        .unwrap();
    assert_eq!(t.parent(t.entries.len() - 1, outer), None);
    assert_eq!(calls[0].result.as_ref().unwrap().text, "6");
    let inner = turn
        .items
        .iter()
        .position(|i| matches!(i, Item::Tool(t) if t.call.id == "n1"))
        .unwrap();
    assert_eq!(t.parent(t.entries.len() - 1, inner), Some("outer"));
    let nested = calls[1].result.as_ref().unwrap();
    assert_eq!(nested.run.unwrap().duration_ms, 12);
    assert_eq!(turn.calls.len(), 2, "nested calls are not model responses");
    assert_eq!(
        t.state.messages, 4,
        "nested calls are not conversation messages"
    );
}

#[test]
fn turn_model_is_historical_and_does_not_follow_later_settings() {
    let t = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-11-02T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w","settings":{"model":"gpt-6.1-sol","effort":"high"}}}"#,
        r#"{"seq":2,"time":"2026-11-02T10:00:00Z","type":"turn.start","turn_start":{"id":"one"}}"#,
        r#"{"seq":3,"time":"2026-11-02T10:00:01Z","type":"turn.end","turn_end":{"id":"one","status":"done"}}"#,
        r#"{"seq":4,"time":"2026-11-02T10:00:02Z","type":"settings","settings":{"model":"other-model","effort":"low"}}"#,
        r#"{"seq":5,"time":"2026-11-02T10:00:03Z","type":"turn.start","turn_start":{"id":"two"}}"#,
        r#"{"seq":6,"time":"2026-11-02T10:00:04Z","type":"turn.end","turn_end":{"id":"two","status":"done"}}"#,
        r#"{"seq":7,"time":"2026-11-02T10:00:05Z","type":"settings","settings":{"model":"next-model"}}"#,
    ]));
    assert_eq!(t.turn_model(0), Some("gpt-6.1-sol"));
    assert_eq!(t.turn_model(1), Some("other-model"));
    assert_eq!(t.state.session.settings.model, "next-model");
    assert_eq!(t.turn_model(99), None);
    let old = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-11-02T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-11-02T10:00:00Z","type":"turn.start","turn_start":{"id":"old"}}"#,
    ]));
    assert_eq!(old.turn_model(0), None);
}

#[test]
fn a_compaction_request_opens_its_turn_instead_of_a_discard() {
    let t = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-18T12:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-10-18T12:00:00Z","type":"input","input":{"id":"c","mode":"queue","compact":true}}"#,
        r#"{"seq":3,"time":"2026-10-18T12:00:00Z","type":"turn.start","turn_start":{"id":"t"}}"#,
        r#"{"seq":4,"time":"2026-10-18T12:00:00Z","type":"discard","discard":{"input":"c","reason":"compaction requested"}}"#,
        r#"{"seq":5,"time":"2026-10-18T12:00:00Z","type":"compact","compact":{"start":0,"summary":"earlier"}}"#,
        r#"{"seq":6,"time":"2026-10-18T12:00:00Z","type":"turn.end","turn_end":{"id":"t","status":"done"}}"#,
    ]));
    let turn = only_turn(&t);
    let notes: Vec<_> = turn
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Note(note) => Some(note),
            _ => None,
        })
        .chain(t.entries.iter().filter_map(|entry| match entry {
            Entry::Note(note) => Some(note),
            _ => None,
        }))
        .collect();
    // the request opens the turn, then the compaction it asked for.
    assert!(
        matches!(
            notes[..],
            [Note::CompactRequested { .. }, Note::Compact { .. }]
        ),
        "{notes:?}"
    );
    assert_eq!(t.state.queue(), []);
}

#[test]
fn a_compaction_request_that_never_ran_is_a_discard() {
    let t = Transcript::from_events(&events(&[
        r#"{"seq":1,"time":"2026-10-18T12:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#,
        r#"{"seq":2,"time":"2026-10-18T12:00:00Z","type":"input","input":{"id":"c","mode":"queue","compact":true}}"#,
        r#"{"seq":3,"time":"2026-10-18T12:00:00Z","type":"discard","discard":{"input":"c","reason":"the server restarted before this input ran"}}"#,
    ]));
    let notes: Vec<_> = t
        .entries
        .iter()
        .filter_map(|entry| match entry {
            Entry::Note(note) => Some(note),
            _ => None,
        })
        .collect();
    assert!(
        matches!(notes[..], [Note::Discard { text, .. }] if text == "/compact"),
        "{notes:?}"
    );
}

#[test]
fn native_voice_replaces_a_corrected_line_in_its_original_turn() {
    let mut transcript = Transcript::default();
    let mut push = |seq: u64, payload: serde_json::Value| {
        let mut value = payload;
        value["seq"] = seq.into();
        value["time"] = "2026-10-19T10:00:01Z".into();
        transcript.push(&serde_json::from_value(value).unwrap());
    };
    let line = |generation, id, text| {
        serde_json::json!({
            "type": "voice", "voice": {"action":"utterance", "room":"r","generation":generation,
                                        "utterance_id":id,"text":text,"role":"user"}
        })
    };
    push(
        1,
        serde_json::json!({"type":"session","session":{"id":"s","cwd":"/w"}}),
    );
    push(
        2,
        serde_json::json!({"type":"turn.start","turn_start":{"id":"t"}}),
    );
    push(3, line(1, "u", "yes"));
    push(4, line(1, "v", "yes"));
    push(
        5,
        serde_json::json!({"type":"turn.end","turn_end":{"id":"t","status":"done"}}),
    );
    push(6, line(2, "u", "yes"));
    push(7, line(1, "u", "yeah"));
    let turn = transcript.turns().next().unwrap();
    let notes: Vec<_> = turn
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Note(Note::Voice { voice, .. }) => Some(voice.text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(notes, ["yeah", "yes"]);
    assert!(
        matches!(transcript.entries.last(), Some(Entry::Note(Note::Voice { voice, .. })) if voice.generation == Some(2) && voice.text == "yes")
    );
}
