use super::*;
use serde_json::Value;

const LOG: &str = "Compiling pricing\nrunning 4 tests\ntest one ... ok\nmore\nlast line\n";

fn run() -> (Value, Value) {
    let facts = json!({
        "shell":{"id":"sh7", "exit_code":0, "output_bytes":LOG.len(), "duration_ms":23},
        "tests":{"runner":"cargo", "totals":{"tests":4,"passed":3,"skipped":1}}
    });
    let body = json!({"id":"sh7", "running":false, "exit_code":0, "output":LOG});
    (facts, body)
}

fn direct(
    command: &str,
    facts: &Value,
    body: &Value,
    width: usize,
    lookup: Option<&str>,
) -> String {
    let mut tools = Tools::new(true);
    tools.start("", &call("c", "shell", json!({"command":command})), width);
    let facts = serde_json::from_value(facts.clone()).unwrap();
    let text = body.to_string();
    let result = Outcome {
        facts: Some(&facts),
        lookup,
        ..outcome(&text)
    };
    tools.finish_from("", &result, width, true)
}

#[test]
fn agent_calls_stay_compact_and_expanded_views_keep_the_runner_log() {
    let (facts, body) = run();
    let facts = serde_json::from_value(facts).unwrap();
    let text = body.to_string();
    for parent in ["", "p"] {
        for compact in [true, false] {
            let mut tools = Tools::new(compact);
            tools.start(
                parent,
                &call("c", "shell", json!({"command":"cargo test --lib"})),
                80,
            );
            let outcome = Outcome {
                lookup: Some("sh7"),
                facts: Some(&facts),
                ..outcome(&text)
            };
            let shown = tools.finish_from(parent, &outcome, 80, !compact);
            assert_eq!(shown.contains("3 passed, 1 skipped"), compact, "{shown}");
            assert_eq!(shown.contains("Compiling"), !compact, "{shown}");
            assert!(!shown.contains("/output"), "{shown}");
        }
    }
}

#[test]
fn completed_test_runs_keep_outcomes_and_lookup_ahead_of_boilerplate() {
    let (mut facts, body) = run();
    for (command, runner) in [
        ("cargo test --lib -- --skip applies_discount", "cargo"),
        ("go test -v ./...", "go"),
        ("pytest tests/test_pricing.py", "pytest"),
        ("python3 -m pytest tests", "pytest"),
        ("vitest run", "vitest"),
        ("jest src/checkout", "jest"),
    ] {
        facts["tests"]["runner"] = json!(runner);
        for width in [24, 32, 54, 86, 120] {
            let text = direct(command, &facts, &body, width, Some("sh7"));
            for expected in [
                "3 passed",
                "1 skipped",
                "/output sh7",
                command.split(' ').next().unwrap(),
            ] {
                assert!(
                    text.contains(expected),
                    "{width} missing {expected:?}: {text}"
                );
            }
            assert!(
                !text.contains("Compiling") && !text.contains("failed"),
                "{text}"
            );
            assert!(text.lines().all(|line| line.width() < width), "{text}");
            if width >= 54 {
                assert!(text.lines().next().unwrap().contains(command), "{text}");
            }
            if width > 86 {
                assert_eq!(text.lines().count(), 1, "{text}");
            }
        }
    }
}

#[test]
fn failed_tests_show_the_first_recorded_case_and_assertion() {
    let (mut facts, mut body) = run();
    facts["shell"]["exit_code"] = json!(101);
    body["exit_code"] = json!(101);
    facts["tests"]["totals"] = json!({"tests":5,"passed":2,"failed":2,"skipped":1});
    facts["tests"]["files"] = json!([{"cases":[
        {"name":"total","status":"pass"},
        {"name":"discount","status":"fail","location":"cart.rs:8:5",
        "message":"assertion 1 == 2 failed\n  left: 1000\n right: 900"},
        {"name":"other","status":"fail","message":"later failure"}
    ]}]);
    for width in [22, 32, 54, 86, 120] {
        let text = direct("cargo test --lib", &facts, &body, width, Some("sh7"));
        if width >= 32 {
            assert!(
                text.lines().next().unwrap().contains("cargo test --lib"),
                "{text}"
            );
        }
        for expected in [
            "! run",
            "cargo test",
            "exit 101",
            "2 failed",
            "1 skipped",
            "/output sh7",
            "discount",
            "cart.rs:8:5",
            "left: 1000",
            "right: 900",
        ] {
            assert!(
                text.contains(expected),
                "{width} missing {expected:?}: {text}"
            );
        }
        assert!(
            !text.contains("Compiling") && !text.contains("later failure"),
            "{text}"
        );
        assert!(!text.ends_with('…'), "{text}");
        assert!(
            text.lines().all(|line| line.width() < width),
            "{width}: {text}"
        );
    }
    facts["tests"]["runner"] = json!("go");
    facts["tests"]["files"][0]["cases"][1] = json!({
        "name":"TestCart","status":"fail","location":"cart_test.go:9",
        "message":"cart_test.go:9: wrong price\u{1b}[2J\nnext\nlast\nnot shown"
    });
    let row = direct("go test -v .", &facts, &body, 80, Some("sh7"));
    assert_eq!(row.matches("cart_test.go:9").count(), 1, "{row}");
    assert!(
        row.contains("wrong price") && !row.contains('\x1b') && !row.contains("not shown"),
        "{row}"
    );
}

#[test]
fn a_successful_test_count_cannot_explain_a_failed_command_or_vice_versa() {
    let (mut facts, mut body) = run();
    for (exit, failed) in [(1, 0), (-9, 0), (-9, 1), (0, 1), (1, 1)] {
        facts["shell"]["exit_code"] = json!(exit);
        body["exit_code"] = json!(exit);
        facts["tests"]["totals"] = json!({"tests":4,"passed":4-failed,"failed":failed});
        let text = direct("cargo test", &facts, &body, 60, Some("sh7"));
        assert!(
            text.contains("Compiling") && !text.contains("passed"),
            "{text}"
        );
    }
}

#[test]
fn go_benchmarks_keep_the_preview_even_when_tests_pass() {
    let log = "=== RUN   TestEmpty\n--- PASS: TestEmpty (0.00s)\n\
        BenchmarkPrice\nBenchmarkPrice-16 10 18.00 ns/op 0 B/op 0 allocs/op\nPASS\n";
    let (mut facts, mut body) = run();
    facts["tests"] = json!({"runner":"go", "totals":{"tests":1,"passed":1}});
    facts["shell"]["output_bytes"] = json!(log.len());
    body["output"] = json!(log);
    for flag in [
        "-bench . -benchmem",
        "-bench=.",
        "-test.bench .",
        "-test.bench=.",
        "--bench=.",
        "--test.bench .",
    ] {
        let command = format!("go test -v {flag}");
        let text = direct(&command, &facts, &body, 92, Some("sh7"));
        for expected in ["=== RUN", "ns/op", "allocs/op", "/output sh7"] {
            assert!(text.contains(expected), "{command}: {text}");
        }
        assert!(!text.contains("1 passed"), "{command}: {text}");
    }
}

#[test]
fn requested_pytest_output_survives_combined_flags() {
    let (mut facts, body) = run();
    facts["tests"]["runner"] = json!("pytest");
    for flags in [
        "-s",
        "-vs",
        "-sv",
        "-xvs",
        "--capture=no",
        "--show-capture=all",
    ] {
        let command = format!("uv run pytest {flags} test_collect.py");
        let text = direct(&command, &facts, &body, 80, Some("sh7"));
        assert!(text.contains("Compiling"), "{command}: {text}");
    }
}

#[test]
fn incomplete_or_ambiguous_test_runs_keep_the_actual_output() {
    let (facts, body) = run();
    for command in [
        "cargo test && git diff",
        "cargo test; echo done",
        "cargo test | cat",
        "cargo test\nother",
        "cargo test # example",
        "cargo test $(args)",
        "cargo test 'args'",
        "cargo test -- --nocapture",
        "cargo test -- --show-output",
        "go test .",
        "cargo test >log",
        &format!("cargo test {} && next", "x".repeat(8192)),
    ] {
        let text = direct(command, &facts, &body, 60, Some("sh7"));
        assert!(text.contains("Compiling"), "{command}: {text}");
    }
    assert!(direct("cargo test", &facts, &body, 60, None).contains("Compiling"));
    for (path, value) in [
        ("/shell/id", json!("sh5")),
        ("/shell/truncated", json!(true)),
        ("/shell/background", json!(true)),
        ("/shell/output_bytes", json!(1000)),
        ("/shell/exit_code", json!(null)),
        ("/tests/totals/passed", json!(2)),
        ("/tests/totals/passed", json!(u64::MAX)),
        ("/tests/totals/tests", json!(0)),
    ] {
        let mut altered = facts.clone();
        let (parent, key) = path.rsplit_once('/').unwrap();
        altered.pointer_mut(parent).unwrap()[key] = value;
        let text = direct("cargo test", &altered, &body, 60, Some("sh7"));
        assert!(text.contains("Compiling"), "{path}: {text}");
    }
    for (key, value) in [
        ("id", json!("sh1")),
        ("running", json!(true)),
        ("exit_code", json!(2)),
        ("truncated", json!(true)),
        ("warning", json!("advisory")),
        ("error", json!("reason")),
    ] {
        let mut altered = body.clone();
        altered[key] = value;
        let text = direct("cargo test", &facts, &altered, 60, Some("sh7"));
        assert!(text.contains("Compiling"), "{key}: {text}");
    }
}
