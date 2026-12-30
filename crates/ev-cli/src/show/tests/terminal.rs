use super::*;
use crate::terminal::TerminalTranscript;
use unicode_width::UnicodeWidthStr as _;

fn process(call: &str, args: &Value, id: &str, exit: Option<i64>) -> [Value; 2] {
    [
        message(&json!({"role":"assistant","tool_calls":[
            {"id":call, "name":"shell", "arguments":args}]})),
        message(&json!({"role":"tool","tool_call_id":call,
            "text":json!({"id":id,"running":exit.is_none(),"exit_code":exit,"output":"hidden result"}).to_string(),
            "facts":{"shell":{"id":id, "background":exit.is_none(), "exit_code":exit, "duration_ms":1234}}})),
    ]
}

fn poll(call: &str, id: &str, exit: Option<i64>) -> [Value; 2] {
    process(call, &json!({"action":"poll","id":id}), id, exit)
}

#[test]
fn a_question_keeps_its_place_and_each_reply_state_only_in_the_terminal() {
    let mut events = vec![
        start("t"),
        calls("c", "ask"),
        json!({"type":"question", "question":{"id":"q", "call_id":"c","questions":[
            {"question":"Which **directory**?", "hint":"hidden hint", "options":[{"title":"hidden option"}]},
            {"question":"Which branch?\x1b[2J"}]}}),
    ];
    let pending = history(&events);
    let text = pending.terminal(72, 1);
    assert!(text.contains("? waiting  Which **directory**?"), "{text}");
    assert!(
        text.contains(r"? waiting  Which branch?\u{1b}[2J"),
        "{text}"
    );
    assert!(
        !text.contains("hidden") && !text.contains("· ask"),
        "{text}"
    );
    assert!(text.ends_with("turn running\n"));
    assert_eq!(pending.text(), history(&events[..2]).text());
    assert_eq!(turns(&pending), turns(&history(&events[..2])));

    events.push(
        json!({"type":"answer", "answer":{"question":"q","answers":[{"text":"hidden reply"},{}]}}),
    );
    events.extend([result("c", ""), says("Proceeding."), end("t", "done", "")]);
    let answered = history(&events);
    let text = answered.terminal(72, 1);
    let (before, after) = text.split_once("? answered  Which **directory**?").unwrap();
    assert!(
        before.contains("working") && after.contains("Proceeding."),
        "{text}"
    );
    assert!(after.contains("? skipped  Which branch?"), "{text}");
    assert!(
        !text.contains("hidden") && !text.contains("· ask"),
        "{text}"
    );
    assert!(
        answered
            .terminal(19, 1)
            .lines()
            .all(|line| line.width() < 19)
    );
    events[3] = json!({"type":"answer","answer":{"question":"q","reason":"hidden reason"}});
    let text = history(&events).terminal(72, 1);
    assert_eq!(text.matches("? withdrawn").count(), 2, "{text}");
    assert!(!text.contains("hidden"));
    events.drain(2..4);
    assert_eq!(answered.text(), history(&events).text());
    assert_eq!(turns(&answered), turns(&history(&events)));
}

#[test]
fn a_question_never_hides_an_interrupted_call_or_waits_after_turn_end() {
    let loaded = history(&[
        start("t"),
        calls("c", "ask"),
        json!({"type":"question","question":{"id":"q","call_id":"c","questions":[{"question":"Ready?"}]}}),
        end("t", "interrupted", ""),
    ]);
    let text = loaded.terminal(72, 1);
    assert!(
        text.contains("ask [interrupted; outcome unknown]"),
        "{text}"
    );
    assert!(text.contains("? unanswered  Ready?"), "{text}");
}

#[test]
fn concurrent_children_keep_their_own_identity_and_status() {
    let mut events = vec![start("t")];
    for (call, status, machine) in [
        ("first", "running", ""),
        ("second", ev_protocol::TURN_FAILED, "builder"),
    ] {
        let child = ev_protocol::child_id("abc", call);
        events.extend([
            message(&json!({"role":"assistant","tool_calls":[{"id":call,"name":"subagent","arguments":{"task":"hidden arguments"}}]})),
            json!({"type":"delegation","delegation":{"action":"start","call":call,
                "child":child,"machine":machine,"task":"hidden task","status":"starting"}}),
            result(call, ""),
            json!({"type":"delegation","delegation":{"action":"update","child":child,"status":status}}),
        ]);
    }
    events.push(end("t", "done", ""));
    let text = history(&events).terminal(72, 1);
    let rows: Vec<_> = text.lines().collect();
    assert_eq!(rows.len(), 2, "{text}");
    for (line, name, status) in [(rows[0], "first", "running"), (rows[1], "second", "failed")] {
        let id = ev_protocol::child_id("abc", name);
        assert!(
            line.contains(&id[..12]) && !line.contains(&id) && line.contains(status),
            "{line}"
        );
    }
    assert!(
        rows[1].contains("builder") && !text.contains("hidden"),
        "{text}"
    );
}

#[test]
fn split_panes_keep_the_command_and_id_before_padding_and_duration() {
    let mut events = vec![start("t")];
    events.extend(process(
        "c",
        &json!({"command":"cargo test --locked"}),
        "sh6",
        Some(0),
    ));
    events.extend(process(
        "d",
        &json!({"command":"gh pr create --draft"}),
        "sh10",
        Some(0),
    ));
    events.push(end("t", "done", ""));
    let loaded = history(&events);
    let narrow = loaded.terminal(31, 1);
    assert!(narrow.contains("cargo test … [sh6]"), "{narrow}");
    assert!(narrow.contains("gh pr create … [sh10]"), "{narrow}");
    assert!(narrow.lines().all(|line| line.width() < 31), "{narrow}");
    assert_eq!(narrow.lines().count(), 2, "{narrow}");
    assert_eq!(loaded.terminal(48, 1).matches("1.2s").count(), 2);
}

#[test]
fn a_plan_update_shows_progress_without_reprinting_the_plan() {
    let mut records = vec![
        start("t"),
        message(
            &json!({"role":"assistant","tool_calls":[{"name":"plan","id":"c","arguments":{}}]}),
        ),
        message(
            &json!({"role":"tool","tool_call_id":"c","text":"hidden payload",
            "facts":{"plan":{"title":"hidden title","steps":[
                {"text":"hidden one","status":"done"},{"text":"hidden two","status":"in_progress"}]}}}),
        ),
    ];
    assert_eq!(
        history(&records).terminal(80, 1),
        "· plan [1/2 done]\n\n  turn running\n"
    );
    records.push(end("t", "done", ""));
    assert_eq!(history(&records).terminal(80, 1), "· plan [2/2 done]\n");
}

#[test]
fn a_recorded_shell_warning_survives_output_release_without_leaking_text() {
    let mut events = vec![start("t")];
    events.extend(process("r", &json!({"command":"cargo test"}), "sh9", None));
    events.extend(poll("p", "sh9", Some(0)));
    events.push(end("t", "done", ""));
    let plain = history(&events);
    for (warning, expected) in [
        (json!("hidden advice"), true),
        (json!(""), false),
        (Value::Null, false),
        (json!({"text":"hidden advice"}), false),
    ] {
        events[4]["message"]["text"] = json!(
            json!({"id":"sh9","running":false,
            "exit_code":0,"warning":warning,"output":"hidden fixture"})
            .to_string()
        );
        let recorded = history(&events);
        let shown = recorded.terminal(72, 1);
        assert_eq!(shown.contains("exit 0 | check output"), expected, "{shown}");
        assert_eq!(shown.starts_with("! run"), expected, "{shown}");
        assert_eq!(shown.matches("sh9").count(), 1, "{shown}");
        assert!(
            !shown.contains("hidden") && !shown.contains("failed"),
            "{shown}"
        );
        assert_eq!(recorded.text(), plain.text());
        assert_eq!(turns(&recorded), turns(&plain));
    }
}

#[test]
fn recorded_test_outcomes_keep_commands_and_omit_arguments_and_messages() {
    for (command, runner) in [
        ("cargo test", "cargo"),
        ("uv run pytest", "pytest"),
        ("go test", "go"),
        ("python3 -m pytest", "pytest"),
    ] {
        let [call, mut observation] = process(
            "run",
            &json!({"command":format!("{command} hidden")}),
            "sh9",
            Some(0),
        );
        observation["message"]["facts"]["tests"] = json!({
            "runner":runner,
            "totals":{"tests":4,"passed":3,"skipped":1},
            "files":[{"cases":[{"name":"fixture","status":"pass","message":"hidden output"}]}]
        });
        let text = history(&[
            start("t"),
            call.clone(),
            observation.clone(),
            end("t", "done", ""),
        ])
        .terminal(96, 1);
        assert!(
            text.contains("3 passed, 1 skipped")
                && text.contains(command)
                && !text.contains("hidden"),
            "{text}"
        );
        observation["message"]["facts"]["shell"]["truncated"] = json!(true);
        let text = history(&[start("t"), call, observation, end("t", "done", "")]).terminal(96, 1);
        assert!(
            text.contains("output truncated") && !text.contains("passed"),
            "{text}"
        );
    }
}

#[test]
fn a_redacted_command_does_not_add_a_placeholder_line_in_a_split_pane() {
    let mut events = vec![start("t")];
    for i in 1..=8 {
        events.extend(process(
            &format!("c{i}"),
            &json!({"command":"compile hidden && report"}),
            &format!("sh{i}"),
            Some(0),
        ));
    }
    events.push(end("t", "done", ""));
    let history = history(&events);
    for width in [16, 20, 23, 32, 80] {
        let text = history.terminal(width, 1);
        assert_eq!(text.lines().count(), 8, "{text}");
        assert!(
            text.lines()
                .all(|line| line.starts_with("· run") && line.width() < width),
            "{text}"
        );
        assert_eq!(text.matches("[sh").count(), 8, "{text}");
        assert!(
            !text.contains("hidden") && !text.contains("shell command"),
            "{text}"
        );
    }
}

#[test]
fn shell_labels_omit_arguments_and_keep_the_recorded_process() {
    let mut events = vec![start("t")];
    for (i, command) in [
        "gh pr create --title 'hidden title' --body-file hidden-file",
        "cargo test --locked -p ev-cli hidden-arg",
        "cargo test; printf hidden-text",
        "git status && git push",
        "git diff > hidden-path",
        "gh issue create --title 'unterminated",
        "cargo test $(hidden)",
        "cargo test\nhidden",
        "gh pr hidden",
    ]
    .iter()
    .enumerate()
    {
        events.extend(process(
            &format!("c{i}"),
            &json!({"command":command}),
            &format!("sh{i}"),
            Some(0),
        ));
    }
    events.push(end("t", "done", ""));
    let text = history(&events).terminal(72, 1);
    assert!(!text.contains("hidden"), "{text}");
    assert!(
        text.contains("gh pr create … [sh0]") && text.contains("cargo test … [sh1]"),
        "{text}"
    );
    assert_eq!(text.matches("cargo test").count(), 1, "{text}");
    assert!(
        !text.contains("git ") && !text.contains("gh issue"),
        "{text}"
    );
    assert_eq!(text.matches("[sh").count(), 9, "{text}");
    assert!(text.contains("1.2s"), "{text}");
}

#[test]
fn group_only_the_contiguous_observations_of_the_run_in_view() {
    let mut events = vec![start("t1")];
    events.extend(process("c", &json!({"command":"cargo test"}), "sh1", None));
    events.extend(poll("p", "sh1", None));
    events.extend(poll("q", "sh1", Some(7)));
    events.push(end("t1", "done", ""));
    let text = history(&events).terminal(72, 1);
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(
        text.contains("! run") && text.contains("exit 7") && text.contains("sh1"),
        "{text}"
    );
    events.insert(
        5,
        message(&json!({"role":"assistant","phase":"commentary","text":"Still waiting."})),
    );
    let text = history(&events).terminal(72, 1);
    let (before, after) = text.split_once("• Still waiting.").unwrap();
    assert!(
        before.contains("run") && !before.contains("exit 7"),
        "{text}"
    );
    assert!(
        after.contains("observe") && after.contains("exit 7"),
        "{text}"
    );
    events.extend([start("t2")]);
    events.extend(poll("r", "sh1", Some(7)));
    events.push(end("t2", "done", ""));
    let loaded = history(&events);
    let last = loaded.terminal(72, 1);
    assert!(
        last.contains("observe") && last.contains("sh1") && last.contains("exit 7"),
        "{last}"
    );
    assert_eq!(loaded.terminal(72, 2).matches("exit 7").count(), 2);
    assert_eq!(loaded.text().matches("tool shell:").count(), 4);
}

#[test]
fn saved_approval_metadata_does_not_split_a_process() {
    let [call, result] = process("c", &json!({"command":"gh pr create"}), "sh1", None);
    let mut events = vec![
        start("t"),
        call,
        json!({"type":"approval","approval":{"id":"a","call_id":"c","tool":"shell","effect":"hidden approval"}}),
        json!({"type":"decision","decision":{"approval":"a","approved":true}}),
        result,
    ];
    events.extend(poll("p", "sh1", Some(0)));
    events.push(end("t", "done", ""));
    let text = history(&events).terminal(72, 1);
    assert!(text.contains("gh pr create [sh1]"), "{text}");
    assert!(
        text.lines()
            .any(|line| line.trim() == "Tool approval: allowed"),
        "{text}"
    );
    assert!(!text.contains("hidden approval"), "{text}");
    assert_eq!(
        text.lines().filter(|line| line.contains("[sh1]")).count(),
        1
    );
}

#[test]
fn saved_approvals_without_a_call_keep_their_own_line() {
    let text = history(&[
        start("t"),
        json!({"type":"approval","approval":{"id":"a","tool":"shell"}}),
        json!({"type":"decision","decision":{"approval":"a","approved":true}}),
        json!({"type":"approval","approval":{"id":"b","tool":"shell"}}),
        end("t", "done", ""),
    ])
    .terminal(72, 1);
    assert_eq!(
        text.lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect::<Vec<_>>(),
        ["Tool approval: allowed", "Tool approval requested"]
    );
}

#[test]
fn distinct_failed_and_skipped_operations_stay_visible() {
    let mut events = vec![start("t")];
    events.extend(process("c", &json!({"command":"cargo test"}), "sh1", None));
    events.extend(process("d", &json!({"command":"cargo build"}), "sh2", None));
    let [poll1, mut failure] = poll("p1", "sh2", None);
    failure["message"]["failed"] = true.into();
    events.extend([poll1, failure]);
    let [poll2, mut skipped] = poll("p2", "sh2", None);
    skipped["message"]["skipped"] = true.into();
    events.extend([poll2, skipped]);
    events.extend(poll("p3", "sh1", Some(4)));
    events.push(end("t", "done", ""));
    let text = history(&events).terminal(72, 1);
    assert_eq!(text.lines().count(), 5, "{text}");
    assert!(
        text.contains("failed") && text.contains("sh2 [skipped]") && text.contains("exit 4"),
        "{text}"
    );
}

#[test]
fn shell_wait_reports_an_inherited_failure_without_an_origin() {
    let recorded = history(&[
        start("t2"),
        message(&json!({"role":"assistant","tool_calls":[
            {"id":"join","name":"shell","arguments":{"action":"wait","ids":["1:sh2"]}}]})),
        message(&json!({"role":"tool","tool_call_id":"join","text":json!({
            "complete":true,"results":[
                {"id":"1:sh2","running":false,"exit_code":7,"output":"failed"}
            ]
        }).to_string()})),
        end("t2", "done", ""),
    ]);
    assert_eq!(recorded.text(), "tool shell: failed (exit 7)\n");
    assert_eq!(turns(&recorded)[0]["tools"][0]["exit_code"], 7);
    assert!(recorded.terminal(100, 1).contains("exit 7"));
}

#[test]
fn shell_wait_preserves_the_original_failure_in_every_replay() {
    let mut events = yielded("sh1", "c1");
    events.push(lifecycle(
        "sh1",
        json!({"phase":"exited","duration_ms":2000,"exit_code":7}),
        "2026-11-13T00:00:02Z",
    ));
    events.push(start("t2"));
    events.extend(process("c2", &json!({"command":"echo ok"}), "sh2", None));
    events.push(message(&json!({"role":"assistant","tool_calls":[
        {"id":"join","name":"shell","arguments":{"action":"wait","ids":["sh1","sh2"]}}]})));
    events.push(message(
        &json!({"role":"tool","tool_call_id":"join","text":json!({
        "complete":true,"results":[
            {"id":"sh1","running":false,"exit_code":7,"output":"failed"},
            {"id":"sh2","running":false,"exit_code":0,"output":"ok"}
        ]
    }).to_string()}),
    ));
    events.push(end("t2", "done", ""));
    let recorded = history(&events);
    assert!(
        recorded.text().contains("failed (exit 7)"),
        "{}",
        recorded.text()
    );
    assert_eq!(turns(&recorded)[0]["tools"][0]["exit_code"], 7);
    let terminal = recorded.terminal(100, 2);
    assert_eq!(terminal.matches("exit 7").count(), 1, "{terminal}");
    events.retain(|e| e["type"] != "shell.lifecycle");
    let legacy = history(&events);
    assert_eq!(turns(&legacy)[0]["tools"][0]["exit_code"], 7);
    assert!(legacy.terminal(100, 2).contains("exit 7"));
}

#[test]
fn a_yield_takes_its_outcome_only_from_matching_evidence() {
    let time = "2026-11-13T00:00:02Z";
    let mut events = yielded("sh1", "c1");
    let render = |events: &[Value]| history(events).terminal(80, 1);
    assert!(render(&events).contains("running"));
    events.push(lifecycle(
        "sh1",
        json!({"phase":"tracking_lost","reason":"restart"}),
        time,
    ));
    assert!(render(&events).contains("outcome unknown"));
    events.pop();
    events.push(lifecycle(
        "sh1",
        json!({"phase":"exited","duration_ms":2000,"exit_code":7}),
        time,
    ));
    let line = render(&events);
    assert!(
        line.starts_with("! run") && line.contains("2.0s") && line.contains("exit 7"),
        "{line}"
    );
    let mut wrong = yielded("sh1", "another");
    wrong.push(events.pop().unwrap());
    assert!(!render(&wrong).contains("exit 7"));
    events.push(lifecycle(
        "sh1",
        json!({"phase":"stop_requested","force":true}),
        "2026-11-13T00:00:01Z",
    ));
    events.push(lifecycle(
        "sh1",
        json!({"phase":"exited","duration_ms":2000,"exit_code":-9}),
        time,
    ));
    let line = render(&events);
    assert!(
        line.starts_with("· run") && line.contains("exit -9 | stop requested"),
        "{line}"
    );
}

impl History {
    fn terminal(&self, columns: usize, last: usize) -> String {
        let mut view = TerminalTranscript::new(columns, false);
        let mut out = Vec::new();
        for (turn, outcome) in self.turns(last) {
            view.turn(&mut out, &self.transcript, turn, outcome)
                .unwrap();
        }
        String::from_utf8(out).unwrap()
    }
}

#[test]
fn scheduled_instruction_keeps_a_literal_schedule_prefix_in_history() {
    // The instruction can contain a pasted schedule header. Only the
    // actual wrapper around it, not any literal part of it, is metadata.
    let instruction = "[ev schedule copied]\n\nExplain the log.";
    let history = history(&[
        input("i", instruction),
        start("t"),
        message(&json!({
            "role": "user", "input": "i", "from": "schedule",
            "text": ev_protocol::scheduled_message("outer", instruction),
        })),
        end("t", "done", ""),
    ]);
    let text = history.terminal(120, 1);
    assert!(
        text.contains("· scheduled run: [ev schedule copied]"),
        "{text}"
    );
    assert!(text.contains("Explain the log."), "{text}");
    assert!(!text.contains("[ev schedule outer:"), "{text}");
}

#[test]
fn only_public_messages_and_summaries_appear_in_order() {
    let history = history(&[
        input("i", "**literal**"),
        start("t"),
        user("i", "**literal**"),
        message(&json!({"role":"user", "text":"hidden notice"})),
        message(&json!({"role":"user", "text":"hidden instructions", "skill":"notes"})),
        message(
            &json!({"role":"assistant", "phase":"commentary", "text":"**Checking** now.",
            "tool_calls":[{"id":"c", "name":"web_search", "arguments":{"query":"hidden query"}}]}),
        ),
        message(&json!({"role":"tool", "tool_call_id":"c", "text":"hidden result", "failed":true})),
        message(
            &json!({"role":"assistant", "text":"It [failed](ev:ref/sh1) safely.",
            "marks":[{"kind":"ref", "src":[3,23], "text":[4,10]}]}),
        ),
        end("t", "done", ""),
        start("t2"),
        says("**Still** here."),
    ]);
    let text = history.terminal(60, 2);
    assert!(!text.contains("hidden"), "{text}");
    let compact = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(
        compact,
        "> **literal** • Checking now. ! search [failed] It failed safely. Still here. turn running"
    );
    assert_eq!(history.terminal(60, 1), "  Still here.\n\n  turn running\n");
}

#[test]
fn terminal_replies_have_no_preview_limit_and_cannot_control_the_terminal() {
    let repeated = "long ".repeat(16_000);
    let history = history(&[
        start("t"),
        says(&format!("{repeated}end\x1b[2J")),
        end("t", "error", "rejected\u{202e}\nmore"),
    ]);
    let text = history.terminal(28, 1);
    assert_eq!(text.matches("long").count(), 16_000);
    assert!(text.contains(r"end\u{1b}[2J") && text.contains(r"rejected\u{202e}"));
    assert!(!text.contains(['\x1b', '\u{202e}']));
    assert!(text.lines().all(|line| line.width() < 28));
}

#[test]
fn terminal_keeps_each_interruption_skip_and_missing_result() {
    let history = history(&[
        start("t"),
        calls("one", "read_file"),
        result("one", "interrupted"),
        calls("two", "edit_file"),
        result("two", "skipped"),
        calls("three", "shell"),
        end("t", "interrupted", ""),
    ]);
    let text = history.terminal(72, 1);
    assert_eq!(text.matches("interrupted").count(), 3, "{text}");
    assert!(
        text.contains("skipped") && text.contains("turn interrupted"),
        "{text}"
    );
}

#[test]
fn review_regression_shell_replay_keeps_relayed_approval_between_polls() {
    let mut events = vec![start("t")];
    events.extend(process("c", &json!({"command":"sleep 1"}), "sh1", None));
    events.push(json!({"type":"approval", "approval":{"id":"a", "call_id":"c", "tool":"shell", "delegation":"child"}}));
    events.extend(poll("p", "sh1", Some(7)));
    events.push(end("t", "done", ""));
    let text = history(&events).terminal(72, 1);
    assert!(text.contains("Tool approval requested"), "{text}");
    assert!(text.contains("exit 7"), "{text}");
}
