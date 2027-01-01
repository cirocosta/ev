use super::*;
use crate::terminal::compact::SHELL_DECODES;
use ev_protocol::{Facts, ShellFacts, ShellStopRequest};
use serde_json::{Value, json};

fn start(tools: &mut Tools, parent: &str, args: Value) {
    tools.start(
        parent,
        &ToolCall {
            id: "call".into(),
            name: "shell".into(),
            arguments: args,
        },
        80,
    );
}

fn record(
    recent: &mut Recent,
    tools: &mut Tools,
    parent: &str,
    id: &str,
    value: &Value,
    state: &State,
) -> bool {
    let facts = Facts {
        shell: Some(ShellFacts {
            id: id.into(),
            ..Default::default()
        }),
        ..Default::default()
    };
    let text = value.to_string();
    let result = Outcome {
        id: "call",
        text: &text,
        facts: Some(&facts),
        ..Default::default()
    };
    let before = SHELL_DECODES.get();
    let indexed = recent.record(tools, parent, &result, state).is_some();
    tools.finish(parent, &result, 80);
    assert!(SHELL_DECODES.get() - before <= 1);
    indexed
}

fn running(id: &str, output: &str) -> Value {
    json!({"id":id,"running":true,"output":output})
}

#[test]
fn shell_wait_indexes_each_matching_tail_once_without_a_single_lookup() {
    for quoted in [false, true] {
        check_wait_tails(quoted);
    }
}

fn check_wait_tails(quoted: bool) {
    let mut tools = Tools::new(true);
    let mut recent = Recent::default();
    let state = State::default();
    for id in ["sh1", "sh2"] {
        start(&mut tools, "", json!({"command":"run"}));
        assert!(record(
            &mut recent,
            &mut tools,
            "",
            id,
            &running(id, "part"),
            &state
        ));
    }
    for first in ["sh3", "sh1"] {
        let ids = json!([first, "sh2"]);
        let ids = if quoted { json!(ids.to_string()) } else { ids };
        start(&mut tools, "parent", json!({"action":"wait","ids":ids}));
        let text = json!({"complete":true,"results":[
            {"id":"sh1","running":false,"exit_code":0,"output":"ial"},
            {"id":"sh2","running":false,"exit_code":7,"output":" two"}
        ]})
        .to_string();
        let result = Outcome {
            id: "call",
            text: &text,
            ..Default::default()
        };
        let before = SHELL_DECODES.get();
        assert!(recent.record(&tools, "parent", &result, &state).is_none());
        tools.finish("parent", &result, 80);
        assert!(SHELL_DECODES.get() - before <= 1);
    }
    for (id, output) in [("sh1", "partial"), ("sh2", "part two")] {
        let view = recent.display(id, &state, false);
        assert!(view.contains(output), "{view}");
        assert!(
            !view.contains("ialial") && !view.contains("two two"),
            "{view}"
        );
    }
    let view = recent.display("sh2", &state, false);
    assert!(view.contains("exit 7"), "{view}");
}

#[test]
fn a_null_action_with_a_command_still_records_output() {
    let mut tools = Tools::new(true);
    let mut recent = Recent::default();
    let state = State::default();
    start(&mut tools, "", json!({"action":null,"command":"run"}));
    assert!(record(
        &mut recent,
        &mut tools,
        "",
        "sh1",
        &running("sh1", "hello"),
        &state
    ));
    assert!(recent.display("sh1", &state, false).contains("hello"));
}

#[test]
fn direct_and_nested_calls_with_the_same_id_keep_distinct_processes_across_turns() {
    for compact in [true, false] {
        let mut tools = Tools::new(compact);
        let mut recent = Recent::default();
        let state = State::default();
        start(&mut tools, "", json!({"command":"run"}));
        start(&mut tools, "p", json!({"action":"poll","id":"sh3"}));
        record(
            &mut recent,
            &mut tools,
            "p",
            "sh1",
            &running("sh1", "wrong"),
            &state,
        );
        record(
            &mut recent,
            &mut tools,
            "",
            "sh1",
            &running("sh1", "part"),
            &state,
        );
        tools.clear();
        start(&mut tools, "q", json!({"action":"poll","id":"sh1"}));
        let done = json!({"id":"sh1","running":false,"exit_code":4,"output":"ial\n\u{1b}[2J","truncated":true});
        record(&mut recent, &mut tools, "q", "sh1", &done, &state);
        let view = recent.display("sh1", &state, false);
        assert!(
            view.contains("│ partial\n") && view.contains("exit 4"),
            "{view}"
        );
        assert!(
            view.contains("not live") && view.contains("owner truncated"),
            "{view}"
        );
        assert!(!view.contains("wrong") && !view.contains('\x1b'), "{view}");
        assert!(!view.contains("unavailable"), "{view}");
    }
}

#[test]
fn malformed_and_foreign_results_never_supply_recorded_output() {
    let state = State::default();
    let mut recent = Recent::default();
    let mut tools = Tools::new(true);
    for (args, parent, facts_id, result) in [
        (
            json!({"command":"run"}),
            "wrong",
            "sh1",
            running("sh1", "a"),
        ),
        (json!({"command":"run"}), "", "sh2", running("sh1", "b")),
        (
            json!({"action":"poll","id":"sh2"}),
            "",
            "sh1",
            running("sh1", "c"),
        ),
        (
            json!({"action":"stop","id":"sh2"}),
            "",
            "sh1",
            running("sh1", "d"),
        ),
        (json!({"action":"list"}), "", "sh1", running("sh1", "e")),
        (
            json!({"command":"run"}),
            "",
            "sh1",
            json!({"id":"sh1","output":"x"}),
        ),
        (
            json!({"command":"run"}),
            "",
            "sh1",
            json!({"id":"sh1","running":true,"output":"x","exit_code":0}),
        ),
        (
            json!({"command":"run"}),
            "",
            "sh1",
            json!({"id":"sh1","running":true,"output":"x","exit_code":"invalid"}),
        ),
    ] {
        start(&mut tools, "", args);
        assert!(!record(
            &mut recent,
            &mut tools,
            parent,
            facts_id,
            &result,
            &state
        ));
        assert!(recent.0.is_empty(), "{result}");
        tools.clear();
    }
    for id in [
        "",
        "sh",
        "sh+2",
        "shx",
        "sh2\n",
        "sh18446744073709551616",
        "sh000000000000000000001",
    ] {
        assert!(!process_id(id), "{id}");
    }
}

#[test]
fn unconfirmed_observations_do_not_contribute_bytes() {
    let mut tools = Tools::new(true);
    let mut recent = Recent::default();
    start(&mut tools, "", json!({"command":"run"}));
    for (exit, skipped, interrupted) in [(1, false, false), (0, true, false), (0, false, true)] {
        let facts: Facts =
            serde_json::from_value(json!({"shell":{"id":"sh1","exit_code":exit}})).unwrap();
        let result = Outcome {
            id: "call",
            text: r#"{"id":"sh1","running":false,"exit_code":0,"output":"wrong"}"#,
            skipped,
            interrupted,
            facts: Some(&facts),
            ..Default::default()
        };
        recent.record(&tools, "", &result, &State::default());
        assert!(recent.0.is_empty());
    }
}

fn lifetime() -> ShellLifetime {
    ShellLifetime {
        id: "sh1".into(),
        call_id: "call".into(),
        command: "first\ncommand".into(),
        cwd: "/work".into(),
        pid: 1,
        started: "2026-10-23T00:00:00Z".parse().unwrap(),
        stop_requests: vec![],
        end: None,
    }
}

#[test]
fn lookup_hints_list_retained_processes_without_changing_the_selection() {
    let mut recent = Recent::default();
    let mut tools = Tools::new(true);
    for id in ["sh1", "sh20", "sh21"] {
        start(&mut tools, "", json!({"command":"run"}));
        record(
            &mut recent,
            &mut tools,
            "",
            id,
            &running(id, "private output"),
            &State::default(),
        );
    }
    let hint = |draft, width| recent.hint(draft, width).unwrap();
    assert_eq!(hint("/output ", 80), "Recent  sh21  sh20  sh1");
    assert_eq!(hint("/output sh2", 80), "Recent  sh21  sh20");
    assert_eq!(hint("/output sh", 17), "Recent  sh21");
    assert_eq!(hint("/output sh20", 20), "Enter show sh20");
    assert_eq!(hint("/output sh20", 80), "Enter show sh20  ·  Ctrl-C clear");
    assert_eq!(hint("/output ", 8), "sh21");
    assert!(hint("/output", 80).contains("Space recent IDs"));
    assert_eq!(hint("/output", 34), "Enter direct  ·  Space IDs");
    assert_eq!(
        hint("/output sh8888888888888888888", 34),
        "No recent output"
    );
    for cols in 1usize..=80 {
        for draft in [
            "/output",
            "/output ",
            "/output sh20",
            "/output sh1 sh2",
            "/output sh8",
        ] {
            assert!(crate::terminal::feed::cells(&hint(draft, cols)) <= cols.saturating_sub(3));
        }
    }
    for draft in ["//output sh1", " /output sh1", "/outputs"] {
        assert_eq!(recent.hint(draft, 80), None, "{draft}");
    }
    assert_eq!(hint("/output sh1 sh2", 80), "/output [shID]");
    assert_eq!(hint("/output sh2\x1b", 80), "/output [shID]");
    assert!(
        recent
            .display("sh20", &State::default(), true)
            .contains("private output")
    );
}

#[test]
fn eviction_caps_all_buffers_and_a_late_poll_reports_the_missing_start() {
    let mut state = State::default();
    state.shell_processes.insert("sh1".into(), lifetime());
    let mut recent = Recent::default();
    let mut tools = Tools::new(true);
    let long = "z".repeat(2 * super::super::BYTES);
    for i in 1..=LIMIT + 1 {
        let id = format!("sh{i}");
        start(&mut tools, "", json!({"command":"run"}));
        record(
            &mut recent,
            &mut tools,
            "",
            &id,
            &running(&id, &long),
            &state,
        );
    }
    assert_eq!(recent.0.len(), LIMIT);
    assert!(
        recent
            .0
            .iter()
            .map(|e| e.tail.bytes.capacity())
            .sum::<usize>()
            <= 512 << 10
    );
    let missing = recent.display("sh1", &state, true);
    assert!(
        missing.contains("No recent output") && missing.contains("sh9, sh8"),
        "{missing}"
    );
    start(&mut tools, "", json!({"action":"poll","id":"sh1"}));
    record(
        &mut recent,
        &mut tools,
        "",
        "sh1",
        &running("sh1", "late"),
        &state,
    );
    let view = recent.display("sh1", &state, true);
    assert!(
        view.contains("Earlier observations") && view.contains("│ late"),
        "{view}"
    );
    assert!(
        view.contains(r"first\ncommand") && !view.contains("zzz"),
        "{view}"
    );
    assert!(
        recent
            .display("sh2", &state, true)
            .contains("No recent output")
    );
}

#[test]
fn stale_running_observations_never_replace_lifecycle_evidence() {
    let mut state = State::default();
    let mut process = lifetime();
    let time = process.started;
    let mut tools = Tools::new(true);
    let mut recent = Recent::default();
    process.end = Some(ShellEnd::Exited {
        time,
        duration_ms: 10,
        exit_code: -9,
    });
    state.shell_processes.insert("sh1".into(), process.clone());
    start(&mut tools, "", json!({"command":"run"}));
    record(
        &mut recent,
        &mut tools,
        "",
        "sh1",
        &running("sh1", "partial"),
        &state,
    );
    let view = recent.display("sh1", &state, true);
    assert!(
        view.contains("exit -9") && !view.contains("running"),
        "{view}"
    );
    assert!(view.contains("before exit"), "{view}");
    process
        .stop_requests
        .push(ShellStopRequest { time, force: true });
    state.shell_processes.insert("sh1".into(), process.clone());
    assert!(
        recent
            .display("sh1", &state, true)
            .contains("exit -9 · stop requested")
    );
    process.end = Some(ShellEnd::TrackingLost {
        time,
        reason: "gone".into(),
    });
    state.shell_processes.insert("sh1".into(), process);
    assert!(
        recent
            .display("sh1", &state, true)
            .contains("tracking lost")
    );
}

#[test]
fn a_stop_observation_reports_what_was_requested_without_assigning_cause() {
    for code in [-9, 0, 7] {
        let state = State::default();
        let mut recent = Recent::default();
        let mut tools = Tools::new(true);
        start(&mut tools, "", json!({"action":"stop","id":"sh1"}));
        let result = json!({"id":"sh1","output":"","running":false,"exit_code":code});
        record(&mut recent, &mut tools, "", "sh1", &result, &state);
        let view = recent.display("sh1", &state, true);
        assert!(
            view.contains(&format!("exit {code} · stop requested")),
            "{view}"
        );
        assert!(!view.contains("stopped"), "{view}");
    }
}
