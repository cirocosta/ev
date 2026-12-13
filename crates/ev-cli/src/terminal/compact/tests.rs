use super::*;
use serde_json::json;
mod runs;

fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: name.into(),
        arguments,
    }
}
fn outcome(text: &str) -> Outcome<'_> {
    Outcome {
        id: "c",
        text,
        ..Default::default()
    }
}

#[test]
fn a_long_name_with_nothing_to_report_is_one_row() {
    let mut summary = Summary::new(&outcome(""), String::new());
    assert_eq!(row("present_plan", &summary, 80), "· present_plan");
    assert_eq!(row("present_plan", &summary, 6), "· pre\nsent_\nplan");
    // anything to say keeps the second row.
    summary.duration = Some(5);
    assert_eq!(
        row("present_plan", &summary, 80),
        "· present_plan\n· tool        5ms"
    );
    summary.duration = None;
    summary.attention = true;
    summary.detail = "presented".into();
    summary.status = "failed".into();
    assert_eq!(
        row("present_plan", &summary, 80),
        "! present_plan\n! tool  presented [failed]"
    );
}

#[test]
fn successful_reads_hide_payloads_and_use_recorded_timing() {
    let mut tools = Tools::new(true);
    assert_eq!(
        tools.start(
            "",
            &call("c", "read_file", json!({"path":"src/main.rs"})),
            80
        ),
        ""
    );
    let run = Run {
        start: "2026-10-30T00:00:00Z".parse().unwrap(),
        duration_ms: 12,
    };
    let facts = Facts {
        read: Some(ev_protocol::ReadFacts {
            path: "src/main.rs".into(),
            start: 1,
            end: 40,
            total: 70,
        }),
        ..Facts::default()
    };
    let row = tools.finish(
        "",
        &Outcome {
            run: Some(&run),
            facts: Some(&facts),
            ..outcome("private file contents")
        },
        80,
    );
    assert_eq!(row, "· read       12ms  src/main.rs:1-40");
    assert!(tools.pending.is_empty());
}

#[test]
fn old_logs_do_not_invent_timing_or_expose_successful_payloads() {
    let mut tools = Tools::new(true);
    tools.start(
        "",
        &call("c", "mcp_long_tool", json!({"query":"private argument"})),
        80,
    );
    let row = tools.finish("", &outcome("private payload"), 80);
    assert!(row.contains("mcp_long_tool"), "{row}");
    assert!(!row.contains("ms") && !row.contains("private"), "{row}");
}

#[test]
fn direct_and_nested_calls_with_identical_ids_do_not_collide() {
    let mut tools = Tools::new(true);
    tools.start("", &call("c", "read_file", json!({"path":"direct"})), 80);
    tools.start("parent-a", &call("c", "edit_file", json!({"path":"a"})), 80);
    tools.start(
        "parent-b",
        &call("c", "write_file", json!({"path":"b"})),
        80,
    );
    assert!(tools.finish("parent-b", &outcome(""), 80).contains("write"));
    assert!(tools.finish("", &outcome(""), 80).contains("direct"));
    assert!(tools.finish("parent-a", &outcome(""), 80).contains("edit"));
    assert!(tools.pending.is_empty());
}

#[test]
fn exceptional_outcomes_and_errors_survive_payload_suppression() {
    for (failed, interrupted, skipped, expected) in [
        (true, false, false, "failed"),
        (false, true, false, "interrupted; outcome unknown"),
        (false, false, true, "skipped"),
    ] {
        let mut tools = Tools::new(true);
        tools.start("", &call("c", "read_file", json!({"path":"x"})), 80);
        let row = tools.finish(
            "",
            &Outcome {
                failed,
                interrupted,
                skipped,
                ..outcome("permission denied\nprivate detail")
            },
            80,
        );
        // a skip is what steering does, not something gone wrong.
        assert_eq!(row.starts_with('!'), !skipped, "{row}");
        assert!(row.contains(expected), "{row}");
        if failed {
            assert!(row.contains("permission denied"), "{row}");
        }
        assert!(!row.contains("private detail"), "{row}");
    }
}

#[test]
fn only_proven_empty_running_polls_are_silent() {
    for (text, failed, interrupted, silent) in [
        (
            r#"{"id":"sh1","running":true,"output":""}"#,
            false,
            false,
            true,
        ),
        (
            r#"{"id":"sh1","running":true,"output":"","truncated":true}"#,
            false,
            false,
            false,
        ),
        (
            r#"{"id":"sh1","running":true,"output":"","error":"pipe failed"}"#,
            false,
            false,
            false,
        ),
        (
            r#"{"id":"sh1","running":false,"output":"","exit_code":7}"#,
            false,
            false,
            false,
        ),
        (
            r#"{"id":"sh1","running":true,"output":""}"#,
            false,
            true,
            false,
        ),
        (
            r#"{"id":"sh1","running":true,"output":""}"#,
            true,
            false,
            false,
        ),
        ("malformed", false, false, false),
    ] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call("c", "shell", json!({"action":"poll","id":"sh1"})),
            80,
        );
        let row = tools.finish(
            "",
            &Outcome {
                failed,
                interrupted,
                ..outcome(text)
            },
            80,
        );
        assert_eq!(row.is_empty(), silent, "{row:?} from {text}");
    }
    let mut tools = Tools::new(true);
    let row = tools.finish("", &outcome(r#"{"running":true,"output":""}"#), 80);
    assert_ne!(row, "");
}

#[test]
fn shell_exit_and_error_are_visible_even_without_failed_flag() {
    for (text, expected) in [
        (
            r#"{"id":"sh1","running":false,"exit_code":7,"output":"test failed\nprivate details"}"#,
            "exit 7",
        ),
        (
            r#"{"id":"sh1","running":false,"error":"pipe failed","output":""}"#,
            "pipe failed",
        ),
    ] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call("c", "shell", json!({"command":"cargo test"})),
            100,
        );
        let row = tools.finish("", &outcome(text), 100);
        assert!(row.contains(expected) && row.contains("sh1"), "{row}");
        assert!(!row.contains("private details"), "{row}");
    }
}

#[test]
fn shell_warning_keeps_the_reported_exit_and_surfaces_a_late_diagnostic() {
    for (action, body, expected) in [
        (
            "run",
            "one\ntwo\nthree\nfour\nerror[E0308]: mismatched types\n",
            "error[E0308]",
        ),
        (
            "poll",
            "one\ntwo\nthree\nfour\nthread 'fixture' panicked at line 1\n",
            "panicked",
        ),
        ("run", "error[E0308]: fixture\n", "error[E0308]"),
    ] {
        for width in [32, 56, 86] {
            let mut tools = Tools::new(true);
            tools.start(
                "",
                &call(
                    "c",
                    "shell",
                    json!({"command":"check | cat", "action":action}),
                ),
                width,
            );
            let text = json!({"id":"sh4","running":false,"exit_code":0,
                "warning":"hidden model guidance","output":body})
            .to_string();
            let shown = tools.finish_from("", &outcome(&text), width, true);
            assert!(
                shown.starts_with("! ")
                    && shown.contains("exit 0")
                    && shown.contains("check output"),
                "{shown}"
            );
            assert!(
                shown.contains("sh4") && !shown.contains("hidden") && !shown.contains("failed"),
                "{shown}"
            );
            assert_eq!(shown.matches(expected).count(), 1, "{shown}");
            if body.starts_with("one") {
                let (_, tail) = shown.split_once("│ four").unwrap();
                assert!(
                    tail.contains("diagnostic") && tail.contains(expected),
                    "{shown}"
                );
            }
            assert!(shown.lines().all(|s| s.width() < width), "{shown}");
        }
    }
}

#[test]
fn a_clipped_diagnostic_prefix_cannot_hide_a_different_error() {
    let mut tools = Tools::new(true);
    tools.start("", &call("c", "shell", json!({"command":"build"})), 24);
    let text = json!({"id":"sh1", "running":false, "exit_code":2,
        "output":"error[E0499]: cannot borrow more than once\n"})
    .to_string();
    let row = tools.finish_from("", &outcome(&text), 24, true);
    assert!(row.contains("diagnostic") && row.contains("once"), "{row}");
    assert!(row.lines().all(|line| line.width() < 24), "{row}");
}

#[test]
fn a_shell_warning_does_not_turn_a_program_call_into_a_failure() {
    let mut tools = Tools::new(true);
    tools.start("", &program_call(), 80);
    tools.start("p", &call("c", "shell", json!({"command":"check"})), 80);
    let text = json!({"id":"sh2","running":false,"exit_code":0,
        "warning":"possible mismatch","output":"error[E0308]: private fixture"})
    .to_string();
    let shown = tools.finish("p", &outcome(&text), 80);
    assert!(
        shown.contains("exit 0 | check output") && !shown.contains("private"),
        "{shown}"
    );
    let program = tools.finish(
        "",
        &Outcome {
            id: "p",
            ..outcome("")
        },
        80,
    );
    assert!(
        program.contains("1 call") && !program.contains("failed"),
        "{program}"
    );
    for (action, result) in [
        ("stop", outcome(&text)),
        (
            "run",
            Outcome {
                skipped: true,
                ..outcome(&text)
            },
        ),
        (
            "poll",
            Outcome {
                interrupted: true,
                ..outcome(&text)
            },
        ),
        (
            "run",
            outcome(r#"{"id":"sh2","running":false,"exit_code":0,"warning":""}"#),
        ),
        (
            "run",
            outcome(r#"{"id":"sh2","running":false,"exit_code":2,"warning":"hint"}"#),
        ),
        (
            "poll",
            outcome(r#"{"id":"sh2","running":true,"warning":"hint"}"#),
        ),
    ] {
        tools.start("", &call("c", "shell", json!({"action":action})), 80);
        let row = tools.finish("", &result, 80);
        assert!(!row.contains("check output"), "{row}");
    }
}

#[test]
fn failed_poll_prefers_a_diagnostic_to_the_build_banner() {
    for (body, diagnostic) in [
        (
            "running 7 tests\ntest terminal::sessions::tests::shows_title ... FAILED\n",
            "terminal::sessions::tests::shows_title",
        ),
        (
            "   error[E0308]: mismatched types\n",
            "error[E0308]: mismatched types",
        ),
        ("fatal: not on a branch\n", "fatal: not on a branch"),
        (
            "--- FAIL: TestCreate (0.01s)\n",
            "--- FAIL: TestCreate (0.01s)",
        ),
    ] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call("c", "shell", json!({"action":"poll","id":"sh12"})),
            64,
        );
        let text = json!({
            "id":"sh12","exit_code":101,
            "output": format!("    Finished test profile\n{}\n{body}private details", "file 界\n".repeat(10_000))
        }).to_string();
        let row = tools.finish("", &outcome(&text), 64);
        assert!(row.contains(diagnostic), "{row}");
        assert!(row.contains("exit 101") && row.contains("sh12"), "{row}");
        assert!(
            !row.contains("Finished") && !row.contains("private"),
            "{row}"
        );
    }
}

#[test]
fn successful_shell_keeps_its_lookup_id_when_the_command_clips() {
    for width in [24, 40, 72] {
        let mut tools = Tools::new(true);
        tools.start("", &call("c", "shell", json!({"command":"cargo test --locked --workspace --no-fail-fast -- --test-threads=2"})), width);
        let row = tools.finish(
            "",
            &outcome(r#"{"id":"sh27","exit_code":0,"output":"hidden"}"#),
            width,
        );
        assert!(
            row.contains("sh27") && row.contains("cargo"),
            "{width}: {row}"
        );
        assert!(!row.contains("hidden"), "{row}");
        assert!(row.lines().all(|line| line.width() < width), "{row}");
    }
}

#[test]
fn compact_test_failures_name_the_case_before_runner_output() {
    let facts: Facts = serde_json::from_value(json!({
        "tests": {
            "totals":{"tests":3,"failed":1,"skipped":1},
            "files":[{"cases":[{"name":"tests::adds","status":"pass"},
                               {"name":"tests::totals","status":"fail"}]}]
        }
    }))
    .unwrap();
    for (exit, error, reason) in [
        (101, "", "tests::totals"),
        (0, "", "tests::totals"),
        (1, "pipe failed", "pipe failed"),
    ] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call("c", "shell", json!({"command":"cargo test --workspace"})),
            80,
        );
        let envelope = json!({"id":"sh1","exit_code":exit,"output":"Compiling shop","error":error})
            .to_string();
        let row = tools.finish(
            "",
            &Outcome {
                facts: Some(&facts),
                ..outcome(&envelope)
            },
            80,
        );
        assert!(row.contains(reason), "{row}");
        assert!(!row.contains("Compiling shop"), "{row}");
        assert!(row.contains("3 tests, 1 failed"), "{row}");
    }
}

#[test]
fn long_failures_keep_the_command_and_a_bounded_diagnostic() {
    let error = "error: this session is read-only: its permission mode refuses every call that would change files, run or stop commands, change memory, or message other sessions, and every call that needs a person's approval; no one is asked. Do not retry it; read, search, and report instead";
    for width in [30, 60, 94] {
        for (parent, name, args, hint) in [
            ("", "shell", json!({"command":"pwd"}), "pwd"),
            (
                "program",
                "read_file",
                json!({"path":"src/lib.rs"}),
                "src/lib.rs",
            ),
        ] {
            let mut tools = Tools::new(true);
            tools.start(parent, &call("c", name, args), width);
            let row = tools.finish(
                parent,
                &Outcome {
                    failed: true,
                    ..outcome(error)
                },
                width,
            );
            assert!(row.contains(hint) && row.contains("[failed]"), "{row}");
            assert!(row.contains("  │ error: this session"), "{row}");
            assert!(
                row.lines().count() <= 4 && row.lines().all(|line| line.width() < width),
                "{row}"
            );
            assert!(row.ends_with('…') || row.ends_with("instead"), "{row}");
        }
    }
}

#[test]
fn diagnostics_move_below_a_command_without_shifting_its_column() {
    let mut summary = Summary::new(&outcome(""), "cargo test …".into());
    summary.duration = Some(199);
    summary.status = "sh6".into();
    let normal = row("run", &summary, 72);
    summary.attention = true;
    summary.reason =
        "pods::tests::pool_capacity_refusal_survives_replay_and_clears_on_retry".into();
    summary.status = "exit 101 | sh7 | 1 test, 1 failed".into();
    let failed = row("run", &summary, 72);
    assert_eq!(
        failed.split_once("cargo test").unwrap().0.width(),
        normal.split_once("cargo test").unwrap().0.width(),
        "{failed}"
    );
    assert!(
        failed.contains(&format!("\n {}", summary.reason)),
        "{failed}"
    );
    assert!(failed.lines().all(|line| line.width() < 72));
}

#[test]
fn narrow_test_failures_keep_the_exit_counts_and_diagnostic() {
    let qualified = "checkout::integration::catalog::recovery::retries_preserve_draft";
    for (case, output, diagnostic) in [
        (Some(qualified), "Compiling shop", "retries_preserve_draft"),
        (
            None,
            "cannot open the test database",
            "cannot open the test database",
        ),
        (
            None,
            "ERROR | database unavailable",
            "ERROR | database unavailable",
        ),
        (None, "", ""),
    ] {
        let cases: Vec<_> = case
            .into_iter()
            .map(|name| json!({"name":name,"status":"fail"}))
            .collect();
        let facts: Facts = serde_json::from_value(json!({"tests":{
            "totals":{"tests":24,"failed":2,"skipped":1}, "files":[{"cases":cases}]
        }}))
        .unwrap();
        for width in [30, 32, 40, 48, 58, 60, 78, 80] {
            let mut tools = Tools::new(true);
            tools.start(
                "",
                &call(
                    "c",
                    "shell",
                    json!({
                        "command":"cargo test --workspace --all-targets --all-features --release"
                    }),
                ),
                width,
            );
            let envelope = json!({"id":"sh1","exit_code":101,"output":output}).to_string();
            let row = tools.finish(
                "",
                &Outcome {
                    failed: true,
                    facts: Some(&facts),
                    ..outcome(&envelope)
                },
                width,
            );
            for label in [
                "cargo test",
                "exit 101",
                "24 tests",
                "2 failed",
                "1 skipped",
                diagnostic,
            ] {
                assert!(
                    row.contains(label),
                    "width {width}, missing {label:?}: {row}"
                );
            }
            assert!(
                !row.contains("exit_code") && !row.contains("Compiling shop"),
                "{row}"
            );
            assert!(row.lines().all(|line| line.width() < width), "{row}");
        }
    }
}

#[test]
fn a_long_test_command_keeps_its_counts_in_view() {
    for (total, skipped, expected) in [(1, 0, "1 test |"), (20, 2, "20 tests, 2 skipped |")] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call(
                "c",
                "shell",
                json!({"command":"cargo test --package the-long-package-name --all-features"}),
            ),
            55,
        );
        let facts =
            serde_json::from_value(json!({"tests":{"totals":{"tests":total,"skipped":skipped}}}))
                .unwrap();
        let row = tools.finish(
            "",
            &Outcome {
                facts: Some(&facts),
                ..outcome(r#"{"exit_code":0}"#)
            },
            55,
        );
        assert!(row.contains(expected), "{row}");
        assert!(!row.contains("0 failed"), "{row}");
    }
}

#[test]
fn partial_shell_facts_do_not_establish_success() {
    let mut tools = Tools::new(true);
    tools.start(
        "",
        &call("c", "shell", json!({"command":"cargo test"})),
        100,
    );
    let facts = Facts {
        shell: Some(ev_protocol::ShellFacts {
            id: "sh1".into(),
            ..ev_protocol::ShellFacts::default()
        }),
        ..Facts::default()
    };
    let row = tools.finish(
        "",
        &Outcome {
            facts: Some(&facts),
            ..outcome("unknown")
        },
        100,
    );
    assert!(
        row.contains("outcome unknown") && !row.contains("ms"),
        "{row}"
    );
}

#[test]
fn facts_show_changes_tests_search_limits_and_child_status() {
    let fixtures = [
        (
            "edit_file",
            json!({"edit":{"path":"x.rs","added":2,"removed":1}}),
            "+2 -1",
        ),
        (
            "grep_files",
            json!({"search":{"matches":3,"files":2,"limited":true}}),
            "3 matches in 2 files, limited",
        ),
        (
            "grep_files",
            json!({"search":{"matches":1,"files":1}}),
            "· grep  1 match in 1 file",
        ),
        (
            "grep_files",
            json!({"search":{"matches":2,"files":1}}),
            "· grep  2 matches in 1 file",
        ),
        (
            "shell",
            json!({"shell":{"id":"sh1","exit_code":0},"tests":{"totals":{"tests":8,"failed":1,"skipped":2}}}),
            "8 tests, 1 failed, 2 skipped",
        ),
        (
            "subagent",
            json!({"subagent":{"child":"child123","machine":"local","status":"interrupted"}}),
            "interrupted",
        ),
    ];
    for (name, facts, expected) in fixtures {
        let mut tools = Tools::new(true);
        tools.start("", &call("c", name, json!({})), 120);
        let facts: Facts = serde_json::from_value(facts).unwrap();
        let row = tools.finish(
            "",
            &Outcome {
                facts: Some(&facts),
                ..outcome("hidden")
            },
            120,
        );
        assert!(row.contains(expected), "{row}");
    }
}

#[test]
fn cache_bounds_and_reset_cannot_hide_unknown_failures() {
    let mut tools = Tools::new(true);
    for i in 0..PENDING + 2 {
        tools.start("", &call(&i.to_string(), &"界".repeat(3000), json!({})), 80);
    }
    assert_eq!(tools.pending.len(), PENDING);
    assert!(tools.pending.iter().all(|call| call.name.len() < FIELD * 2));
    let row = tools.finish(
        "",
        &Outcome {
            id: "0",
            failed: true,
            ..outcome("lost result failed")
        },
        80,
    );
    assert!(
        row.contains("lost result failed") && row.contains("failed"),
        "{row}"
    );
    tools.clear();
    assert!(tools.pending.is_empty());
    assert!(
        tools
            .finish(
                "",
                &Outcome {
                    failed: true,
                    ..outcome("failed after reset")
                },
                80
            )
            .contains("failed after reset")
    );
}

#[test]
fn row_fitting_escapes_controls_and_reserves_status() {
    for width in [0, 1, 2, 8, 20, 40, 80] {
        let mut tools = Tools::new(true);
        tools.start("", &call("c", "mcp_界\x1b[2J", json!({})), width);
        let row = tools.finish(
            "",
            &Outcome {
                failed: true,
                ..outcome("denied\x1b]52;x\x07\nprivate")
            },
            width,
        );
        assert!(!row.contains('\x1b') && !row.contains('\x07'), "{row:?}");
        let flattened = row.replace('\n', "");
        assert!(
            flattened.contains("mcp_界") && flattened.contains("[failed]"),
            "{row}"
        );
        assert!(
            row.lines()
                .all(|line| line.width() <= width.saturating_sub(1).max(2)),
            "width {width}: {row}"
        );
    }
}

#[test]
fn expanded_mode_keeps_headings_and_tool_output() {
    let mut tools = Tools::new(false);
    assert_eq!(
        tools.start("", &call("c", "shell", json!({"command":"echo hello"})), 80),
        "$ echo hello"
    );
    assert!(
        tools
            .finish(
                "",
                &outcome(r#"{"id":"sh1","running":false,"exit_code":0,"output":"hello"}"#),
                80
            )
            .contains("  │ hello")
    );
}

#[test]
fn long_path_hints_keep_the_filename() {
    let mut tools = Tools::new(true);
    let path = format!("/{}target.rs", "long-directory/".repeat(10));
    tools.start("", &call("c", "read_file", json!({"path":path})), 60);
    let row = tools.finish("", &outcome("private"), 60);
    assert!(row.contains("target.rs"), "{row}");
    assert!(row.width() < 60);
}

#[test]
fn structured_shell_failure_survives_evicted_provenance() {
    let mut tools = Tools::new(true);
    let facts = Facts {
        shell: Some(ev_protocol::ShellFacts {
            id: "sh1".into(),
            exit_code: Some(7),
            ..ev_protocol::ShellFacts::default()
        }),
        ..Facts::default()
    };
    let row = tools.finish(
        "",
        &Outcome {
            facts: Some(&facts),
            ..outcome("unknown call failed")
        },
        100,
    );
    assert!(
        row.contains("exit 7") && row.contains("unknown call failed"),
        "{row}"
    );
}

#[test]
fn a_stop_row_preserves_the_observed_exit_without_assigning_cause() {
    for (exit, marker, status) in [(-15, '·', "exit -15"), (7, '!', "exit 7")] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call("c", "shell", json!({"action":"stop","id":"sh1"})),
            80,
        );
        let text = json!({"id":"sh1","running":false,"exit_code":exit,"output":""}).to_string();
        let row = tools.finish("", &outcome(&text), 80);
        assert!(row.starts_with(marker) && row.contains(status), "{row}");
        assert!(!row.contains("stopped"), "{row}");
    }
}

#[test]
fn shell_actions_retain_their_meaning() {
    for (action, text, expected) in [
        ("list", "[]", "0 processes"),
        (
            "stop",
            r#"{"id":"sh1","running":false,"exit_code":0,"output":""}"#,
            "stop",
        ),
    ] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call("c", "shell", json!({"action":action,"id":"sh1"})),
            80,
        );
        let row = tools.finish("", &outcome(text), 80);
        assert!(
            row.starts_with(&format!("· {action}")) && row.contains(expected),
            "{row}"
        );
        assert!(!row.contains("unknown"), "{row}");
    }
}

#[test]
fn long_dynamic_names_cannot_hide_failure_reasons() {
    let mut tools = Tools::new(true);
    tools.start("", &call("c", &"mcp_long_name_".repeat(8), json!({})), 80);
    let row = tools.finish(
        "",
        &Outcome {
            failed: true,
            ..outcome("permission denied\nprivate")
        },
        80,
    );
    assert!(
        row.contains("permission denied") && row.contains("[failed]"),
        "{row}"
    );
    assert!(row.lines().all(|line| line.width() < 80));
}

#[test]
fn failed_running_observations_do_not_erase_failure_status() {
    let mut tools = Tools::new(true);
    tools.start(
        "",
        &call("c", "shell", json!({"action":"poll","id":"sh1"})),
        80,
    );
    let row = tools.finish(
        "",
        &Outcome {
            failed: true,
            ..outcome(r#"{"id":"sh1","running":true,"output":"pipe failed"}"#)
        },
        80,
    );
    assert!(row.contains("failed") && !row.contains("[running"), "{row}");
}

#[test]
fn healthy_shell_status_is_informational() {
    for arguments in [
        json!({"command":"cargo test"}),
        json!({"action":"poll","id":"sh3"}),
    ] {
        let mut tools = Tools::new(true);
        tools.start("", &call("c", "shell", arguments), 100);
        let row = tools.finish(
            "",
            &outcome(r#"{"id":"sh3","running":true,"output":"progress payload"}"#),
            100,
        );
        assert!(
            row.starts_with('·') && row.contains("running") && row.contains("sh3"),
            "{row}"
        );
        assert!(!row.contains("progress payload"), "{row}");
    }
}

#[test]
fn child_status_separates_normal_progress_from_attention() {
    for (status, attention) in [
        ("done", false),
        ("running", false),
        ("starting", false),
        ("failed", true),
        ("skipped", true),
        ("interrupted", true),
        ("unknown", true),
        ("unrecognized-status", true),
    ] {
        for failed in [false, true] {
            let mut tools = Tools::new(true);
            tools.start("", &call("c", "subagent", json!({"action":"poll"})), 120);
            let facts: Facts = serde_json::from_value(json!({"subagent":{
                "child":"child123", "machine":"local", "status":status
            }}))
            .unwrap();
            let row = tools.finish(
                "",
                &Outcome {
                    failed,
                    facts: Some(&facts),
                    ..outcome("hidden payload")
                },
                120,
            );
            assert_eq!(row.starts_with('!'), attention || failed, "{row}");
            assert!(
                row.contains(status) && row.contains("child123") && row.contains("local"),
                "{row}"
            );
            assert!(!row.contains("hidden payload") || failed, "{row}");
        }
    }
}

#[test]
fn starting_child_does_not_clear_exceptional_outcomes() {
    for (failed, skipped, interrupted, label) in [
        (true, false, false, "failed"),
        (false, true, false, "skipped"),
        (false, false, true, "interrupted; outcome unknown"),
    ] {
        let mut tools = Tools::new(true);
        tools.start("", &call("c", "subagent", json!({})), 120);
        let facts: Facts = serde_json::from_value(json!({"subagent":{
            "child":"child123", "status":"starting"
        }}))
        .unwrap();
        let row = tools.finish(
            "",
            &Outcome {
                failed,
                skipped,
                interrupted,
                facts: Some(&facts),
                ..outcome("hidden payload")
            },
            120,
        );
        assert_eq!(row.starts_with("! "), !skipped, "{row}");
        assert!(row.contains(label), "{row}");
    }
}

#[test]
fn shell_ids_are_deduplicated_only_for_exact_id_hints() {
    for (arguments, count) in [
        (json!({"action":"poll","id":"sh3"}), 1),
        (json!({"action":"stop","id":"sh3"}), 1),
        (json!({"command":"echo sh3"}), 2),
        (json!({"action":"poll","id":"sh30"}), 2),
    ] {
        for (running, exit, output) in [
            (false, Some(0), ""),
            (true, None, "progress"),
            (false, Some(7), "failed"),
        ] {
            let mut tools = Tools::new(true);
            tools.start("", &call("c", "shell", arguments.clone()), 160);
            let text =
                json!({"id":"sh3","running":running,"exit_code":exit,"output":output}).to_string();
            let row = tools.finish("", &outcome(&text), 160);
            assert_eq!(row.matches("sh3").count(), count, "{row}");
            if running {
                assert!(row.contains("running"), "{row}");
            }
            if exit == Some(7) {
                assert!(row.contains("exit 7") && row.starts_with('!'), "{row}");
            }
        }
    }
}

#[test]
fn shell_attention_remains_visible_with_informational_status() {
    for (text, explanation) in [
        (
            r#"{"id":"sh3","running":true,"output":"","truncated":true}"#,
            "output truncated",
        ),
        (
            r#"{"id":"sh3","running":true,"output":"","error":"pipe failed"}"#,
            "pipe failed",
        ),
        (
            r#"{"id":"sh3","running":false,"exit_code":7,"output":"test failed"}"#,
            "exit 7",
        ),
        (
            r#"{"id":"sh3","running":false,"output":""}"#,
            "outcome unknown",
        ),
    ] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call("c", "shell", json!({"action":"poll","id":"sh3"})),
            100,
        );
        let row = tools.finish("", &outcome(text), 100);
        assert!(row.starts_with('!') && row.contains(explanation), "{row}");
    }
    let mut tools = Tools::new(true);
    tools.start(
        "",
        &call("c", "shell", json!({"action":"poll","id":"sh3"})),
        100,
    );
    let facts: Facts =
        serde_json::from_value(json!({"tests":{"totals":{"tests":3,"failed":1}}})).unwrap();
    let row = tools.finish(
        "",
        &Outcome {
            facts: Some(&facts),
            ..outcome(r#"{"id":"sh3","running":true,"output":""}"#)
        },
        100,
    );
    assert!(
        row.starts_with('!') && row.contains("3 tests, 1 failed"),
        "{row}"
    );
}

#[test]
fn shell_status_retains_one_process_id_in_narrow_rows() {
    for width in [20, 30, 40, 80] {
        for (running, exit, output) in [(false, Some(7), "failed"), (true, None, "progress")] {
            let mut tools = Tools::new(true);
            tools.start(
                "",
                &call("c", "shell", json!({"action":"poll","id":"sh3"})),
                width,
            );
            let text =
                json!({"id":"sh3","running":running,"exit_code":exit,"output":output}).to_string();
            let row = tools.finish("", &outcome(&text), width);
            assert_eq!(
                row.replace('\n', "").matches("sh3").count(),
                1,
                "width {width}: {row}"
            );
        }
    }
}

fn plan_facts(title: &str, steps: &[(&str, &str)]) -> Facts {
    Facts {
        plan: Some(ev_protocol::Plan {
            title: title.into(),
            steps: steps
                .iter()
                .map(|(text, status)| ev_protocol::Step {
                    text: (*text).into(),
                    status: (*status).into(),
                })
                .collect(),
            ..ev_protocol::Plan::default()
        }),
        ..Facts::default()
    }
}

#[test]
fn plan_equal_title_updates_show_counts_and_current_step() {
    let mut tools = Tools::new(true);
    let updates = [
        ("pending", "pending", "0/2 done", "inspect"),
        ("done", "in_progress", "1/2 done", "verify"),
        ("done", "done", "2/2 done", ""),
    ];
    let rows: Vec<_> = updates
        .iter()
        .map(|(first, second, _, _)| {
            tools.start("", &call("c", "plan", json!({})), 120);
            let facts = plan_facts("Ship CLI", &[("inspect", first), ("verify", second)]);
            tools.finish(
                "",
                &Outcome {
                    facts: Some(&facts),
                    ..outcome("private plan payload")
                },
                120,
            )
        })
        .collect();
    assert_ne!(rows[0], rows[1], "equal-title updates: {rows:?}");
    assert_ne!(rows[1], rows[2], "equal-title updates: {rows:?}");
    for (row, (_, _, progress, current)) in rows.iter().zip(updates) {
        assert!(row.starts_with('·') && row.contains("Ship CLI"), "{row}");
        assert!(row.ends_with(&format!("[{progress}]")), "{row}");
        if current.is_empty() {
            assert!(!row.contains("inspect") && !row.contains("verify"), "{row}");
        } else {
            assert!(row.contains(&format!("Ship CLI | {current}")), "{row}");
        }
        assert!(!row.contains("private plan payload"), "{row}");
    }
}

#[test]
fn plan_current_step_prefers_in_progress_over_earlier_pending() {
    let mut tools = Tools::new(true);
    tools.start("", &call("c", "plan", json!({})), 120);
    let facts = plan_facts(
        "Plan title",
        &[
            ("queued first", "pending"),
            ("active later", "in_progress"),
            ("finished", "done"),
        ],
    );
    let row = tools.finish(
        "",
        &Outcome {
            facts: Some(&facts),
            ..outcome("")
        },
        120,
    );
    assert!(
        row.contains("Plan title | active later") && row.contains("[1/3 done]"),
        "{row}"
    );
    assert!(
        !row.contains("queued first") && !row.contains("finished"),
        "{row}"
    );
    assert!(row.starts_with('·'), "{row}");
}

#[test]
fn plan_legacy_steps_do_not_invent_completion_or_a_current_step() {
    let fixtures: &[(&[(&str, &str)], &str)] = &[
        (&[], ""),
        (&[("unknown step", "")], "0/1 done"),
        (&[("unknown step", "future")], "0/1 done"),
        (
            &[("finished step", "done"), ("unknown step", "future")],
            "1/2 done",
        ),
    ];
    for (steps, progress) in fixtures {
        let mut tools = Tools::new(true);
        tools.start("", &call("c", "plan", json!({})), 120);
        let facts = plan_facts("Legacy title", steps);
        let row = tools.finish(
            "",
            &Outcome {
                facts: Some(&facts),
                ..outcome("")
            },
            120,
        );
        assert!(
            row.starts_with('·') && row.contains("Legacy title"),
            "{row}"
        );
        assert!(
            !row.contains("unknown step") && !row.contains("finished step"),
            "{row}"
        );
        if progress.is_empty() {
            assert!(row.ends_with("Legacy title"), "{row}");
            assert!(!row.contains("0/0 done"), "{row}");
        } else {
            assert!(row.ends_with(&format!("[{progress}]")), "{row}");
        }
    }
}

#[test]
fn plan_progress_survives_unicode_and_control_text_clipping() {
    for long in [false, true] {
        let title = format!(
            "界\x1b[2J\n{}",
            if long {
                "👩‍💻".repeat(400)
            } else {
                String::new()
            }
        );
        let step = format!(
            "👩‍💻\x07\twork{}",
            if long {
                "界".repeat(1000)
            } else {
                String::new()
            }
        );
        let facts = plan_facts(&title, &[("finished", "done"), (&step, "in_progress")]);
        for width in [0, 1, 2, 8, 20, 40, 80, 160] {
            let mut tools = Tools::new(true);
            tools.start("", &call("c", "plan", json!({})), width);
            let row = tools.finish(
                "",
                &Outcome {
                    facts: Some(&facts),
                    ..outcome("")
                },
                width,
            );
            let flattened = row.replace('\n', "");
            assert!(flattened.contains("[1/2 done]"), "width {width}: {row}");
            assert!(row.starts_with('·'), "{row}");
            assert!(
                row.chars().all(|ch| !ch.is_control() || ch == '\n'),
                "{row:?}"
            );
            assert!(
                row.lines()
                    .all(|line| line.width() <= width.saturating_sub(1).max(2)),
                "width {width}: {row}"
            );
            if !long && width == 160 {
                assert!(row.contains("界\\u{1b}[2J | 👩‍💻\\u{7} work"), "{row}");
            }
        }
    }
}

#[test]
fn plan_exceptional_outcomes_keep_title_reason_and_status_without_progress() {
    let facts = plan_facts(
        "Plan title",
        &[("finished", "done"), ("next step", "pending")],
    );
    for failed in [false, true] {
        for skipped in [false, true] {
            for interrupted in [false, true] {
                if !failed && !skipped && !interrupted {
                    continue;
                }
                let mut tools = Tools::new(true);
                tools.start("", &call("c", "plan", json!({})), 120);
                let row = tools.finish(
                    "",
                    &Outcome {
                        failed,
                        skipped,
                        interrupted,
                        facts: Some(&facts),
                        ..outcome("plan refused\nprivate details")
                    },
                    120,
                );
                let status = if skipped {
                    "skipped"
                } else if interrupted {
                    "interrupted; outcome unknown"
                } else {
                    "failed"
                };
                assert_eq!(row.starts_with('!'), !skipped, "{row}");
                assert!(
                    row.contains("Plan title") && row.ends_with(&format!("[{status}]")),
                    "{row}"
                );
                assert!(
                    !row.contains("1/2 done") && !row.contains("next step"),
                    "{row}"
                );
                assert_eq!(row.contains("plan refused"), failed, "{row}");
                assert!(!row.contains("private details"), "{row}");
            }
        }
    }
}

#[test]
fn plan_without_structured_facts_keeps_the_existing_call_hint() {
    let empty = Facts::default();
    for facts in [None, Some(&empty)] {
        let mut tools = Tools::new(true);
        tools.start(
            "",
            &call(
                "c",
                "plan",
                json!({"action":"update","title":"argument title"}),
            ),
            120,
        );
        let row = tools.finish(
            "",
            &Outcome {
                facts,
                ..outcome(
                    r#"{"title":"body title","steps":[{"text":"body step","status":"done"}]}"#,
                )
            },
            120,
        );
        assert!(row.starts_with('·') && row.ends_with("update"), "{row}");
        assert!(
            !row.contains("title") && !row.contains("body step") && !row.contains("done"),
            "{row}"
        );
    }
}

fn program_call() -> ToolCall {
    let source = r#"(call "shell" {"command":"private source"})"#;
    call("p", ev_protocol::CODEMODE_TOOL, json!({"source":source}))
}

fn proposal(tools: &Tools, name: &str, columns: usize) -> String {
    let mut text = String::new();
    tools.append_proposal(
        &mut text,
        &ev_protocol::Approval {
            id: "decision".into(),
            call_id: "c".into(),
            tool: name.into(),
            ..Default::default()
        },
        columns,
    );
    text
}

#[test]
fn proposals_follow_the_pending_call_in_both_layouts() {
    let edit = call(
        "c",
        "edit_file",
        json!({"path":"a", "old_string":"x\ty\r\n  b"}),
    );
    for compact in [true, false] {
        for parent in ["", "p"] {
            let mut tools = Tools::new(compact);
            if !parent.is_empty() {
                tools.start("", &program_call(), 80);
            }
            assert!(!tools.start(parent, &edit, 80).contains("x\ty"));
            assert_eq!(
                proposal(&tools, "edit_file", 36),
                "\n  Proposed edit\n  - x\\u{9}y\\u{d}\n  -   b\n    (empty)"
            );
            assert_eq!(proposal(&tools, "write_file", 80), "");
            assert_eq!(proposal(&tools, "edit_file", 18), "");
            tools.finish(parent, &outcome("done"), 80);
            assert_eq!(proposal(&tools, "edit_file", 80), "");
        }
    }
}

#[test]
fn ambiguous_or_relayed_approvals_never_show_a_guess() {
    let write = call("c", "write_file", json!({"path":"a","content":"private"}));
    for parent in ["", "p"] {
        let mut tools = Tools::new(true);
        tools.start("", &program_call(), 80);
        tools.start("", &write, 80);
        let mut text = String::new();
        let mut approval = ev_protocol::Approval {
            id: "c".into(),
            tool: "write_file".into(),
            ..Default::default()
        };
        tools.append_proposal(&mut text, &approval, 80);
        approval.call_id = "c".into();
        approval.delegation = "child".into();
        tools.append_proposal(&mut text, &approval, 80);
        assert_eq!(text, "");
        tools.start(parent, &write, 80);
        assert_eq!(proposal(&tools, "write_file", 80), "");
        tools.finish(parent, &outcome(""), 80);
        assert_eq!(proposal(&tools, "write_file", 80), "");
    }
    let mut tools = Tools::new(true);
    tools.start("missing", &write, 80);
    assert_eq!(proposal(&tools, "write_file", 80), "");
    tools.clear();
    tools.start("", &write, 80);
    tools.clear();
    assert_eq!(proposal(&tools, "write_file", 80), "");
}

#[test]
fn only_a_recorded_refusal_replaces_the_failure_diagnostic() {
    let approval = ev_protocol::Approval {
        id: "a".into(),
        call_id: "c".into(),
        tool: "shell".into(),
        ..Default::default()
    };
    let command = call("c", "shell", json!({"command":"make check"}));
    for (id, approved, reason, declined) in [
        ("a", false, "", true),
        ("other", false, "", false),
        ("a", true, "", false),
        ("a", false, "the turn ended before a decision", false),
    ] {
        let mut tools = Tools::new(true);
        tools.start("", &program_call(), 80);
        tools.start("p", &command, 80);
        tools.decision(
            &approval,
            &ev_protocol::Decision {
                approval: id.into(),
                approved,
                reason: reason.into(),
            },
        );
        let body = "error: the user declined this action";
        let result = Outcome {
            failed: true,
            ..outcome(body)
        };
        let row = tools.finish("p", &result, 80);
        assert_eq!(row.contains("make check [declined]"), declined, "{row}");
        assert_eq!(row.contains(body), !declined, "{row}");
        tools.start("p", &command, 80);
        assert!(tools.finish("p", &result, 80).contains("[failed]"));
    }
}

#[test]
fn edit_previews_distinguish_a_final_newline_when_the_end_is_visible() {
    let preview = |old: &str, new: &str| {
        let mut tools = Tools::new(true);
        let args = json!({"path":"never-opened", "old_string":old, "new_string":new});
        tools.start("", &call("c", "edit_file", args), 80);
        proposal(&tools, "edit_file", 20)
    };
    assert_eq!(
        preview("a\n", "a"),
        "\n  Proposed edit\n  - a\n    [ends in \\n]\n  + a"
    );
    assert_eq!(
        preview("a", "a\n"),
        "\n  Proposed edit\n  - a\n  + a\n    [ends in \\n]"
    );
    assert_eq!(preview("a\n", "b\n"), "\n  Proposed edit\n  - a\n  + b");
    assert!(!preview("a", "a\nb\nc\nd\ne\n").contains("ends in"));
    assert!(!preview(&"x".repeat(FIELD + 1), "a\n").contains("ends in"));
    assert!(preview("a\r\n", "a").contains("a\\u{d}\n    [ends in \\n]"));
}

#[test]
fn a_proposal_marks_every_omission_and_respects_the_row_budget() {
    let mut tools = Tools::new(true);
    let pair = json!({"old_string":"ab界".repeat(3000),"new_string":"a\n".repeat(9000)});
    let change = call(
        "c",
        "edit_file",
        json!({"path":"b","edits":[pair, pair, pair]}),
    );
    tools.start("", &change, 100);
    let text = proposal(&tools, "edit_file", 23);
    assert!(
        text.starts_with("\n  Proposed edit 1/3\n  - ab界ab界ab界ab界\n  ┊ ab界"),
        "{text}"
    );
    assert!(text.contains("\n  Proposed edit 2/3"));
    assert_eq!(text.matches("truncated").count(), 4);
    assert!(text.ends_with("\n  … 1 more"));
    assert!(text.lines().count() <= 16);
    assert!(text.lines().all(|line| line.width() <= 20));
    let mut tools = Tools::new(true);
    let huge_cluster = format!("x{}", "\u{301}".repeat(FIELD));
    tools.start(
        "",
        &call(
            "c",
            "write_file",
            json!({"path":"a","content":huge_cluster}),
        ),
        80,
    );
    assert_eq!(
        proposal(&tools, "write_file", 80),
        "\n  Proposed file contents\n    … truncated"
    );
}

#[test]
fn incomplete_edits_do_not_describe_a_deletion() {
    for args in [
        json!({"path":"x","edits":[]}),
        json!({"path":"x","old_string":"a","edits":[{"old_string":"a","new_string":"b"}]}),
        json!({"path":"x","edits":[{"old_string":"a"}]}),
        json!({"path":"x","old_string":"a","new_string":null}),
        json!({"path":"x","new_string":"a"}),
    ] {
        let mut tools = Tools::new(true);
        tools.start("", &call("c", "edit_file", args), 80);
        assert_eq!(proposal(&tools, "edit_file", 80), "");
    }
}

#[test]
fn an_open_direct_call_shows_in_the_status_until_its_row_prints() {
    let mut tools = Tools::new(true);
    tools.start("", &call("a", "shell", json!({"command":"sleep 9"})), 80);
    assert_eq!(tools.running().as_deref(), Some("run sleep 9"));
    tools.finish(
        "",
        &Outcome {
            id: "a",
            ..outcome(r#"{"id":"sh1","running":true,"output":""}"#)
        },
        80,
    );
    assert_eq!(tools.running(), None);
}

#[test]
fn the_status_names_the_call_at_work_not_one_still_to_start() {
    let done = |id| Outcome {
        id,
        ..outcome(r#"{"id":"sh1","running":false,"exit_code":0,"output":""}"#)
    };
    let shell = call("a", "shell", json!({"command":"sleep 4"}));
    let read = call("b", "read_file", json!({"path":"sample.txt"}));
    let mut tools = Tools::new(true);
    tools.start("", &shell, 80);
    tools.start("", &read, 80);
    assert_eq!(tools.running().as_deref(), Some("run sleep 4"));
    tools.finish("", &done("a"), 80);
    assert_eq!(tools.running().as_deref(), Some("read sample.txt"));

    // a program runs ahead of the call after it, and through its own children.
    let mut tools = Tools::new(true);
    tools.start("", &program_call(), 80);
    tools.start("", &read, 80);
    assert_eq!(tools.running(), None);
    tools.start("p", &shell, 80);
    assert_eq!(tools.running().as_deref(), Some("program: run sleep 4"));
    tools.finish("p", &done("a"), 80);
    assert_eq!(tools.running(), None);
    tools.finish("", &done("p"), 80);
    assert_eq!(tools.running().as_deref(), Some("read sample.txt"));
}

#[test]
fn program_opens_above_children_shows_the_live_child_and_closes_with_counts() {
    let mut tools = Tools::new(true);
    assert_eq!(tools.start("", &program_call(), 80), "λ program");
    assert_eq!(tools.running(), None);
    let shell = call("a", "shell", json!({"command":"sleep 9\necho x"}));
    assert_eq!(tools.start("p", &shell, 80), "");
    assert_eq!(
        tools.running().as_deref(),
        Some("program: run sleep 9 echo x")
    );
    let first = tools.finish(
        "p",
        &Outcome {
            id: "a",
            ..outcome(r#"{"id":"sh1","running":false,"exit_code":0,"output":"x"}"#)
        },
        80,
    );
    assert!(first.starts_with("· run"), "{first}");
    assert_eq!(tools.running(), None);
    tools.start("p", &call("b", "shell", json!({"command":"false"})), 80);
    let second = tools.finish(
        "p",
        &Outcome {
            id: "b",
            ..outcome(r#"{"id":"sh2","running":false,"exit_code":1,"output":""}"#)
        },
        80,
    );
    assert!(second.starts_with("! run"), "{second}");
    let run = Run {
        start: "2026-10-30T00:00:00Z".parse().unwrap(),
        duration_ms: 1200,
    };
    let row = tools.finish(
        "",
        &Outcome {
            id: "p",
            run: Some(&run),
            ..outcome(r#"{"ok":true}"#)
        },
        80,
    );
    assert_eq!(row, "· program    1.2s  2 calls, 1 failed");
    assert!(tools.pending.is_empty());
}

#[test]
fn failed_program_row_gives_the_reason_and_counts_without_the_source() {
    let mut tools = Tools::new(true);
    tools.start("", &program_call(), 120);
    tools.start("p", &call("a", "read_file", json!({"path":"gone"})), 120);
    tools.finish(
        "p",
        &Outcome {
            id: "a",
            failed: true,
            ..outcome("no such file")
        },
        120,
    );
    let row = tools.finish(
        "",
        &Outcome {
            id: "p",
            failed: true,
            ..outcome("error: line 1, column 9: read_file failed\nprivate detail")
        },
        120,
    );
    assert_eq!(
        row,
        "! program  error: line 1, column 9: read_file failed | 1 call, 1 failed [failed]"
    );
}

#[test]
fn program_without_calls_stays_bare_and_expanded_mode_keeps_the_source() {
    let mut tools = Tools::new(true);
    tools.start("", &program_call(), 80);
    let row = tools.finish(
        "",
        &Outcome {
            id: "p",
            ..outcome("3")
        },
        80,
    );
    assert_eq!(row.trim_end(), "· program");
    let mut expanded = Tools::new(false);
    let header = expanded.start("", &program_call(), 80);
    assert!(header.starts_with("λ (call"), "{header}");
    assert_eq!(expanded.running(), None);
}

#[test]
fn a_narrow_shell_preview_keeps_the_filename_grapheme() {
    let mut tools = Tools::new(true);
    tools.start(
        "",
        &call("c", "shell", json!({"command":"git ls-files"})),
        25,
    );
    let envelope = json!({
        "id":"sh1", "running":false, "exit_code":0, "output":"snapshots/workers/👩🏽‍💻.snap"
    });
    let row = tools.finish_from("", &outcome(&envelope.to_string()), 25, true);
    assert_eq!(row.lines().nth(1), Some("  │ snapshots/workers/…"));
    assert!(row.lines().all(|line| feed::cells(line) < 25), "{row}");
    tools.start(
        "",
        &call("c", "shell", json!({"command":"git ls-files"})),
        26,
    );
    let row = tools.finish_from("", &outcome(&envelope.to_string()), 26, true);
    let expected = if feed::classic_xterm() {
        "  │ snapshots/workers/…"
    } else {
        "  │ snapshots/workers/👩🏽‍💻…"
    };
    assert_eq!(row.lines().nth(1), Some(expected));
}

#[test]
fn direct_shell_runs_and_polls_preview_bounded_output_and_keep_the_exit() {
    let mut tools = Tools::new(true);
    for (action, running, exit) in [("run", true, None), ("poll", false, Some(7))] {
        tools.start(
            "",
            &call("c", "shell", json!({"action":action,"id":"sh1"})),
            40,
        );
        let text = json!({"id":"sh1","running":running,"exit_code":exit,
            "output":"line one\n界\u{1b}[2J\nthird\nfourth\nnot previewed\n"})
        .to_string();
        let shown = tools.finish_from("", &outcome(&text), 40, true);
        assert!(
            shown.contains(if running { "running" } else { "exit 7" }),
            "{shown}"
        );
        assert_eq!(shown.matches("line one").count(), 1, "{shown}");
        assert!(
            shown.contains(
                "  │ line one\n  │ 界\\u{1b}[2J\n  │ third\n  │ fourth\n  │ … preview truncated"
            ),
            "{shown}"
        );
        assert!(
            !shown.contains("not previewed") && !shown.contains('\u{1b}'),
            "{shown}"
        );
    }
    tools.start(
        "",
        &call("c", "shell", json!({"action":"poll","id":"sh1"})),
        40,
    );
    let silent = r#"{"id":"sh1","running":true,"output":""}"#;
    assert_eq!(tools.finish_from("", &outcome(silent), 40, true), "");
}

#[test]
fn only_direct_shell_output_from_a_valid_run_or_poll_envelope_expands_in_compact_mode() {
    let envelope = r#"{"id":"sh1","running":false,"exit_code":0,"output":"kept private"}"#;
    for (parent, name, action, human_shell, text) in [
        ("", "shell", "run", false, envelope),
        ("program", "shell", "poll", false, envelope),
        ("", "read_file", "run", true, envelope),
        ("", "shell", "stop", true, envelope),
        (
            "",
            "shell",
            "run",
            true,
            r#"{"id":"sh1","exit_code":0,"output":"kept private"}"#,
        ),
    ] {
        let mut tools = Tools::new(true);
        tools.start(parent, &call("c", name, json!({"action":action})), 80);
        let row = tools.finish_from(parent, &outcome(text), 80, human_shell);
        assert!(!row.is_empty() && !row.contains("kept private"), "{row}");
    }

    for human_shell in [false, true] {
        let mut tools = Tools::new(false);
        tools.start("", &call("c", "shell", json!({"action":"run"})), 80);
        assert_eq!(
            tools.finish_from("", &outcome(envelope), 80, human_shell),
            "· shell sh1\n  │ kept private"
        );
    }
}
