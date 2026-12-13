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
            if width >= 86 {
                assert_eq!(text.lines().count(), 1, "{text}");
            }
        }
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
