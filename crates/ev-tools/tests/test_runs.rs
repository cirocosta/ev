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

/// Every failure of a run: its file, name, location, and message.
fn failures(command: &str, name: &str) -> Vec<[String; 4]> {
    let facts = parse(command, &fixture(name)).unwrap_or_else(|| panic!("missing facts: {name}"));
    let mut failures = Vec::new();
    for file in &facts.files {
        for case in file.cases.iter().filter(|case| case.status == "fail") {
            failures.push([
                file.file.clone(),
                case.name.clone(),
                case.location.clone(),
                case.message.clone(),
            ]);
        }
    }
    assert_eq!(failures.len() as u64, facts.totals.failed, "{name}");
    failures
}

/// Libtest adds "- should panic" to a test's line, but not to its output's.
#[test]
fn a_failed_should_panic_test_says_why() {
    assert_eq!(
        failures("cargo test", "cargo-should-panic"),
        [
            [
                "src/lib.rs",
                "tests::should - should panic",
                "src/lib.rs:9:29",
                "note: test did not panic as expected at src/lib.rs:9:29",
            ],
            [
                "src/lib.rs",
                "tests::wrong - should panic",
                "src/lib.rs:10:55",
                "bang\nnote: panic did not contain expected string\n      panic message: \"bang\"\n expected substring: \"boom\"",
            ],
        ]
    );
}

/// Go puts a test's result after the text it left without a line end.
#[test]
fn a_go_result_after_unfinished_output_is_counted() {
    let facts = parse("go test -v ./...", &fixture("go-unfinished-line")).expect("facts");
    let totals = facts.totals;
    assert_eq!((totals.tests, totals.passed, totals.failed), (3, 1, 2));
    let found = failures("go test -v ./...", "go-unfinished-line");
    let places: Vec<_> = found.iter().map(|f| [&*f[1], &*f[2]]).collect();
    assert_eq!(
        places,
        [["TestParse", "c_test.go:8"], ["TestSend", "c_test.go:13"]]
    );
}

#[test]
fn a_go_test_with_subtests_is_counted_by_them() {
    let result = |name: &str, state: &str| {
        format!("=== RUN   {name}\n--- {state}: {name} (0.00s)\n    a_test.go:1: {name}\n")
    };
    // '#' and '-' sort before the '/' of a subtest, and "TestAB" is no subtest.
    let output = [
        result("TestA#01", "PASS"),
        result("TestA-1", "PASS"),
        result("TestA/one", "FAIL"),
        result("TestA/one#01", "PASS"),
        result("TestA/two/deep", "PASS"),
        result("TestA/two", "FAIL"),
        result("TestAB", "PASS"),
        result("TestA", "FAIL"),
        "FAIL\nFAIL\tx/a\t0.1s\n".into(),
    ]
    .concat();
    let facts = parse("go test -v", &output).expect("facts");
    let counted: Vec<_> = facts.files[0]
        .cases
        .iter()
        .map(|case| (case.name.as_str(), case.status.as_str()))
        .collect();
    assert_eq!(
        counted,
        [
            ("TestA#01", "pass"),
            ("TestA-1", "pass"),
            ("TestA/one", "fail"),
            ("TestA/one#01", "pass"),
            ("TestA/two/deep", "pass"),
            // it failed by itself: its only subtest passed.
            ("TestA/two", "fail"),
            ("TestAB", "pass"),
        ]
    );
}

/// A test may print what looks like a result, its own included.
#[test]
fn go_output_that_looks_like_a_result_is_not_counted_twice() {
    let counts = |body: &str| {
        let output = format!("{body}FAIL\nFAIL\tshop\t0.002s\n");
        parse("go test -v", &output).map(|facts| (facts.totals.tests, facts.totals.failed))
    };
    let failed = "=== RUN   TestZ\n--- FAIL: TestZ (0.00s)\n";
    for (body, expected) in [
        // its own, then the real one on a line of its own or after text.
        (
            "=== RUN   TestA\nsaw --- PASS: TestA (0.00s)\n--- PASS: TestA (0.00s)\n",
            Some((2, 1)),
        ),
        (
            "=== RUN   TestA\nsaw --- PASS: TestA (0.00s)\nend--- FAIL: TestA (0.00s)\n",
            Some((2, 2)),
        ),
        // of a test that has not started, or has ended.
        (
            "=== RUN   TestA\nsaw --- FAIL: TestB (0.00s)\n--- PASS: TestA (0.00s)\n",
            Some((2, 1)),
        ),
        (
            "=== RUN   TestB\n--- PASS: TestB (0.00s)\n=== RUN   TestA\nsaw --- FAIL: TestB (0.00s)\n--- PASS: TestA (0.00s)\n",
            Some((3, 1)),
        ),
        // each run of a repeated test counts.
        (
            "=== RUN   TestA\nend--- PASS: TestA (0.00s)\n=== RUN   TestA\nend--- PASS: TestA (0.00s)\n",
            Some((3, 1)),
        ),
        // of a test that ended inside a line: nothing tells which one is real.
        (
            "=== RUN   TestB\nend--- PASS: TestB (0.00s)\n=== RUN   TestA\nsaw --- FAIL: TestB (0.00s)\n--- PASS: TestA (0.00s)\n",
            None,
        ),
        // on a line of its own nothing tells which one is real.
        (
            "=== RUN   TestA\n--- FAIL: TestA (0.00s)\n--- PASS: TestA (0.00s)\n",
            None,
        ),
    ] {
        assert_eq!(counts(&format!("{failed}{body}")), expected, "{body}");
    }
}

/// Two files have a `test_total`, and one test's name holds " - ", which
/// also parts a name from its reason in pytest's summary.
#[test]
fn pytest_failures_keep_their_own_names_and_output() {
    for (command, name) in [("pytest", "pytest-names"), ("pytest -v", "pytest-names-v")] {
        let found = failures(command, name);
        let places: Vec<_> = found.iter().map(|f| [&*f[0], &*f[1], &*f[2]]).collect();
        assert_eq!(
            places,
            [
                ["test_cart.py", "test_total", "test_cart.py:5"],
                ["test_cart.py", "test_label[x - y]", "test_cart.py:10"],
                ["test_user.py", "test_total", "test_user.py:3"],
            ],
            "{name}"
        );
        assert!(found[0][3].ends_with("assert 1 == 2"), "{:?}", found[0]);
        assert!(found[1][3].contains("- a\n"), "{:?}", found[1]);
        assert!(found[2][3].ends_with("assert 3 == 4"), "{:?}", found[2]);
    }
}

/// Pytest goes on with the marks of a long file on a line without its name.
#[test]
fn a_pytest_file_that_reports_on_several_lines_is_counted_whole() {
    let facts = parse("pytest", &fixture("pytest-wrapped")).expect("facts");
    let files: Vec<_> = facts.files.iter().map(|f| (&*f.file, f.tests)).collect();
    assert_eq!(files, [("test_cart.py", 150), ("test_user.py", 1)]);
    assert_eq!((facts.totals.passed, facts.totals.failed), (150, 1));
    let found = failures("pytest", "pytest-wrapped");
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0][..3],
        ["test_cart.py", "test_total[100]", "test_cart.py:6"]
    );
}

/// A short traceback starts with the location that ends a long one.
#[test]
fn a_short_pytest_traceback_keeps_its_message() {
    let found = failures("pytest --tb=short", "pytest-short");
    assert_eq!(found[0][2], "test_cart.py:5");
    assert_eq!(
        found[0][3],
        "test_cart.py:5: in test_total\n    assert 1 == 2\nE   assert 1 == 2"
    );
    assert_eq!(found[2][2], "test_user.py:3");
    assert!(found[2][3].contains("E   assert 3 == 4"), "{:?}", found[2]);
}

/// Vitest 5 prints a row for each group and Vitest 4 only its indentation.
/// Both name a test without its groups, and print one error for the tests
/// that failed alike.
#[test]
fn vitest_failures_in_groups_say_why() {
    for name in ["vitest-4", "vitest-5"] {
        let facts = parse("vitest run", &fixture(name)).expect(name);
        assert_eq!(
            (
                facts.totals.tests,
                facts.totals.passed,
                facts.totals.failed,
                facts.totals.skipped
            ),
            (9, 3, 4, 2),
            "{name}"
        );
        let cart = facts.files.iter().find(|f| f.file == "cart.test.js");
        assert_eq!(cart.map(|f| f.cases.len()), Some(8), "{name}");
        let found = failures("vitest run", name);
        let places: Vec<_> = found.iter().map(|f| [&*f[1], &*f[2]]).collect();
        assert_eq!(
            places,
            [
                ["refunds > full", "cart.test.js:7:34"],
                ["refunds > partial > full", "cart.test.js:9:36"],
                ["rejects 1", "cart.test.js:14:47"],
                ["rejects 2", "cart.test.js:14:47"],
            ],
            "{name}"
        );
        assert!(found[0][3].contains("expected 1 to be 2"), "{:?}", found[0]);
        assert!(found[1][3].contains("expected 3 to be 4"), "{:?}", found[1]);
        assert_eq!(found[2][3], "Error: no stock", "{name}");
        assert_eq!(found[3][3], "Error: no stock", "{name}");
    }
}

/// Every heading above one long error gets its whole message, and the
/// failure after them keeps its own.
#[test]
fn many_vitest_headings_share_one_error() {
    use std::fmt::Write as _;
    let (mut rows, mut headings) = (String::new(), String::new());
    for n in 0..50 {
        writeln!(rows, "   × rejects {n} 1ms").unwrap();
        writeln!(headings, " FAIL  cart.test.js > rejects {n}").unwrap();
    }
    let detail = "  detail\n".repeat(20);
    let output = format!(
        " ❯ cart.test.js (51 tests | 51 failed) 9ms\n{rows}   × alone 1ms\n\n\
         {headings}Error: no stock\n{detail} ❯ cart.test.js:14:47\n\
         ⎯⎯⎯\n FAIL  cart.test.js > alone\nError: other\n ❯ cart.test.js:20:1\n⎯⎯⎯\n\
         \n      Tests  51 failed (51)\n"
    );
    let facts = parse("vitest run", &output).expect("facts");
    let cases = &facts.files[0].cases;
    assert_eq!(cases.len(), 51);
    let shared = format!("Error: no stock\n{}", detail.trim_end());
    for case in &cases[..50] {
        assert_eq!(case.message, shared, "{}", case.name);
        assert_eq!(case.location, "cart.test.js:14:47", "{}", case.name);
    }
    assert_eq!(cases[50].message, "Error: other");
    assert_eq!(cases[50].location, "cart.test.js:20:1");
}

/// Two files have a `refunds › full`; a passing file logs after the last.
#[test]
fn jest_failures_keep_their_own_output() {
    let found = failures("jest --verbose", "jest-files");
    let places: Vec<_> = found.iter().map(|f| [&*f[0], &*f[1], &*f[2]]).collect();
    assert_eq!(
        places,
        [
            ["cart.test.js", "refunds › full", "cart.test.js:2:34"],
            ["user.test.js", "refunds › full", "user.test.js:2:57"],
        ]
    );
    assert!(
        found[0][3].starts_with("expect(received)"),
        "{:?}",
        found[0]
    );
    assert!(found[1][3].starts_with("no user\n"), "{:?}", found[1]);
    assert!(!found[1][3].contains("another file"), "{:?}", found[1]);
}

#[test]
fn jest_closes_groups_at_equal_indent() {
    let facts = parse(
        "jest --verbose",
        concat!(
            "PASS ./a.test.js\n",
            "  one\n",
            "    ✓ x (1 ms)\n",
            "  two\n",
            "    ✓ y (1 ms)\n",
            "  ✓ root (1 ms)\n",
            "\nTests:       3 passed, 3 total\n",
        ),
    )
    .unwrap();
    let names: Vec<_> = facts.files[0]
        .cases
        .iter()
        .map(|case| case.name.as_str())
        .collect();
    assert_eq!(names, ["one › x", "two › y", "root"]);
}

/// Jest writes "skipped" or "todo" before the name; the name may too.
#[test]
fn a_skipped_jest_test_keeps_its_whole_name() {
    let facts = parse("jest --verbose", &fixture("jest-files")).unwrap();
    let skipped: Vec<_> = facts.files[0]
        .cases
        .iter()
        .filter(|case| case.status == "skip")
        .map(|case| &*case.name)
        .collect();
    assert_eq!(skipped, ["refunds › skipped rows", "refunds › todo list"]);
}

#[test]
fn repeated_parallel_summaries_keep_their_own_facts() {
    let cases = [
        ("cargo test", "cargo"),
        ("go test -v", "go-v"),
        ("go test -json", "go-json"),
        ("pytest -v", "pytest-v"),
        ("jest --verbose", "jest-verbose"),
        ("vitest run", "vitest"),
    ];
    let reports: Vec<_> = cases
        .into_iter()
        .map(|(command, name)| {
            let output = fixture(name);
            let expected = serde_json::to_value(parse(command, &output).unwrap()).unwrap();
            (command, output, expected)
        })
        .collect();
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let reports = &reports;
            let start = &start;
            scope.spawn(move || {
                start.wait();
                for n in 0..32 {
                    let (command, output, expected) = &reports[(n + thread) % reports.len()];
                    let actual = serde_json::to_value(parse(command, output).unwrap()).unwrap();
                    assert_eq!(&actual, expected);
                }
            });
        }
    });
}
