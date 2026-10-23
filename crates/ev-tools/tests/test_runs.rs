use ev_tools::test_runs::parse;

fn fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/tests/fixtures/test-runners/{name}.txt",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}
#[test]
fn original_runner_fixtures_preserve_counts_and_named_failures() {
    for (command, name, runner, tests, passed, failed, skipped) in [
        ("go test -v ./...", "go-v", "go", 9, 5, 3, 1),
        ("cd x && go test -json ./...", "go-json", "go", 9, 5, 3, 1),
        ("cargo test --no-fail-fast", "cargo", "cargo", 6, 3, 2, 1),
        ("pytest -v", "pytest-v", "pytest", 6, 3, 2, 1),
        ("python -m pytest", "pytest", "pytest", 6, 3, 2, 1),
        ("npx vitest run", "vitest", "vitest", 5, 3, 1, 1),
        ("npm test", "vitest", "vitest", 5, 3, 1, 1),
        ("npx jest --verbose", "jest-verbose", "jest", 5, 3, 1, 1),
    ] {
        let facts = parse(command, &fixture(name))
            .unwrap_or_else(|| panic!("missing facts: {command}, {name}"));
        assert_eq!(facts.runner, runner);
        assert_eq!(
            (
                facts.totals.tests,
                facts.totals.passed,
                facts.totals.failed,
                facts.totals.skipped
            ),
            (tests, passed, failed, skipped),
            "{name}"
        );
        assert!(
            facts
                .files
                .iter()
                .flat_map(|f| &f.cases)
                .filter(|c| c.status == "fail")
                .all(|c| !c.name.is_empty() && !c.message.is_empty()),
            "{name}"
        );
    }
}
#[test]
fn original_failure_messages_and_locations_survive() {
    for (command, name, test, location, message) in [
        (
            "go test -v",
            "go-v",
            "TestTotal",
            "cart_test.go:14",
            "cart_test.go:14: total = 3, want 4",
        ),
        (
            "go test -v",
            "go-v",
            "TestBoom",
            "boom_test.go:8",
            "panic: assignment to entry in nil map",
        ),
        (
            "go test -json",
            "go-json",
            "TestTable/two",
            "cart_test.go:24",
            "two is wrong",
        ),
        (
            "go test -json",
            "go-json",
            "TestBoom",
            "boom_test.go:8",
            "panic: assignment to entry in nil map",
        ),
        (
            "go test -v",
            "go-v",
            "TestSkipped",
            "cart_test.go:18",
            "needs network",
        ),
        (
            "cargo test",
            "cargo",
            "tests::totals",
            "src/lib.rs:14:19",
            "total is off\n  left: 3\n right: 4",
        ),
        (
            "cargo test",
            "cargo",
            "refunds",
            "tests/pay.rs:4:16",
            "refund failed",
        ),
        (
            "pytest -v",
            "pytest-v",
            "test_total",
            "test_cart.py:10",
            "E       assert 3 == 4",
        ),
        (
            "pytest",
            "pytest",
            "TestCart::test_count[2]",
            "test_cart.py:19",
            ">       assert n < 2",
        ),
        (
            "vitest",
            "vitest",
            "payment > refunds",
            "payment.test.js:5:15",
            "- Expected\n+ Received",
        ),
        (
            "jest --verbose",
            "jest-verbose",
            "payment › refunds",
            "payment.test.cjs:5:15",
            "Expected: 2",
        ),
    ] {
        let facts = parse(command, &fixture(name)).unwrap_or_else(|| panic!("missing {name}"));
        let case = facts
            .files
            .iter()
            .flat_map(|file| &file.cases)
            .find(|case| case.name == test)
            .unwrap();
        assert_eq!(case.location, location, "{name}, {test}");
        assert!(
            case.message.contains(message),
            "{name}, {test}: {}",
            case.message
        );
        if test == "TestBoom" {
            assert!(!case.message.contains("goroutine"));
        }
    }
}
#[test]
fn detection_requires_actual_runner_command() {
    for (command, name) in [
        ("GOFLAGS=-count=1 go test -v ./...", "go-v"),
        ("cd svc && go test -v -run TestX . 2>&1", "go-v"),
        ("uv run --with pytest pytest -v", "pytest-v"),
        (".venv/bin/pytest -v tests/", "pytest-v"),
        ("cargo +nightly test -p shop", "cargo"),
        ("pnpm exec vitest run", "vitest"),
        ("yarn test", "vitest"),
    ] {
        assert!(parse(command, &fixture(name)).is_some(), "{command}");
    }
    for command in [
        "echo go test",
        "git commit -m 'go test'",
        "rg pytest",
        "go vet ./...",
    ] {
        assert!(parse(command, &fixture("go-v")).is_none(), "{command}");
    }
    assert!(parse("go test ./...", &fixture("go-plain")).is_none());
    assert!(parse("jest", &fixture("jest")).is_none());
    assert!(parse("go test", &fixture("cargo")).is_none());
}
#[test]
fn incomplete_or_inconsistent_evidence_produces_no_facts() {
    for (command, name, marker) in [
        ("go test -v", "go-v", "--- FAIL: TestBoom"),
        (
            "cargo test",
            "cargo",
            "test result: FAILED. 1 passed; 1 failed; 0 ignored",
        ),
        ("pytest -v", "pytest-v", "=== short"),
        ("vitest", "vitest", "      Tests"),
    ] {
        let output = fixture(name);
        let end = output.find(marker).unwrap();
        assert!(parse(command, &output[..end]).is_none(), "{name}");
    }
    assert!(parse("cargo test","running 2 tests\ntest a ... ok\ntest b ... ok\ntest result: ok. 3 passed; 0 failed; 0 ignored; 0 measured\n").is_none());
    assert!(parse("go test -v","=== RUN   TestA\n--- PASS: TestA (0.00s)\nPASS\nok  \tx/a\t0.1s\n# x/b\nb/b_test.go:3:1: syntax error\nFAIL\tx/b [build failed]\n").is_none());
}
