package testrun

import (
	"fmt"
	"os"
	"path/filepath"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// The fixtures are real runs of small projects with passing, failing, and
// skipped tests, with their paths rewritten.
func TestParse(t *testing.T) {
	for _, c := range []struct {
		command, fixture, want string
	}{
		{"go test -v ./...", "go-v", `go 9 tests, 5 passed, 3 failed, 1 skipped
example.com/shop/a: TestAdd pass; TestTotal fail; TestSkipped skip; TestTable/one pass; TestTable/two fail
example.com/shop/b: TestCharge pass; TestRefund pass
example.com/shop/c: TestFine pass; TestBoom fail`},
		{"cd x && go test -json ./...", "go-json", `go 9 tests, 5 passed, 3 failed, 1 skipped
example.com/shop/b: TestCharge pass; TestRefund pass
example.com/shop/a: TestAdd pass; TestTotal fail; TestSkipped skip; TestTable/one pass; TestTable/two fail
example.com/shop/c: TestFine pass; TestBoom fail`},
		// plain go test does not list the tests that passed
		{"go test ./...", "go-plain", ""},
		{"cargo test --no-fail-fast", "cargo", `cargo 6 tests, 3 passed, 2 failed, 1 skipped
src/lib.rs: tests::slow skip; tests::adds pass; tests::totals fail
tests/pay.rs: charges pass; refunds fail
doc-tests shop: src/lib.rs - add (line 3) pass`},
		{"pytest -v", "pytest-v", `pytest 6 tests, 3 passed, 2 failed, 1 skipped
test_cart.py: test_add pass; test_total fail; test_remote skip; TestCart::test_count[1] pass; TestCart::test_count[2] fail
test_pay.py: test_charge pass`},
		{"python -m pytest", "pytest", `pytest 6 tests, 3 passed, 2 failed, 1 skipped
test_cart.py (5): test_total fail; TestCart::test_count[2] fail
test_pay.py (1)`},
		{"npx vitest run", "vitest", `vitest 5 tests, 3 passed, 1 failed, 1 skipped
cart.test.js (3)
payment.test.js: payment > charges the card pass; payment > refunds fail`},
		{"npm test", "vitest", `vitest 5 tests, 3 passed, 1 failed, 1 skipped
cart.test.js (3)
payment.test.js: payment > charges the card pass; payment > refunds fail`},
		{"npx jest --verbose", "jest-verbose", `jest 5 tests, 3 passed, 1 failed, 1 skipped
payment.test.cjs: payment › charges the card pass; payment › refunds fail
cart.test.cjs: cart › adds items pass; cart › removes items pass; cart › applies coupons skip`},
		// several jest files print no cases without --verbose
		{"npx jest", "jest", ""},
		{"echo go test", "go-v", ""},
		{"go vet ./...", "go-v", ""},
		{"go test ./...", "cargo", ""},
		{"cargo test", "pytest-v", ""},
	} {
		got := summarize(Parse(c.command, fixture(t, c.fixture)))
		if got != c.want {
			t.Errorf("%s on %s:\n%s\nwant:\n%s", c.command, c.fixture, got, c.want)
		}
	}
}

func TestDetect(t *testing.T) {
	for command, fixtureName := range map[string]string{
		"GOFLAGS=-count=1 go test -v ./...":      "go-v",
		"cd svc && go test -v -run TestX . 2>&1": "go-v",
		"uv run --with pytest pytest -v":         "pytest-v",
		".venv/bin/pytest -v tests/":             "pytest-v",
		"cargo +nightly test -p shop":            "cargo",
		"pnpm exec vitest run":                   "vitest",
		"yarn test":                              "vitest",
	} {
		if Parse(command, fixture(t, fixtureName)) == nil {
			t.Errorf("%s: no facts", command)
		}
	}
	for _, command := range []string{"echo go test", "git commit -m 'go test'", "rg pytest"} {
		if Parse(command, fixture(t, "go-v")) != nil {
			t.Errorf("%s: facts", command)
		}
	}
}

func TestFailures(t *testing.T) {
	for _, c := range []struct {
		command, fixture, test, location, message string
	}{
		{"go test -v", "go-v", "TestTotal", "cart_test.go:14", "cart_test.go:14: total = 3, want 4"},
		{"go test -v", "go-v", "TestBoom", "boom_test.go:8", "panic: assignment to entry in nil map"},
		{"go test -json", "go-json", "TestTable/two", "cart_test.go:24", "two is wrong"},
		{"go test -json", "go-json", "TestBoom", "boom_test.go:8", "panic: assignment to entry in nil map"},
		{"go test -v", "go-v", "TestSkipped", "cart_test.go:18", "needs network"},
		{"cargo test", "cargo", "tests::totals", "src/lib.rs:14:19", "total is off\n  left: 3\n right: 4"},
		{"cargo test", "cargo", "refunds", "tests/pay.rs:4:16", "refund failed"},
		{"pytest -v", "pytest-v", "test_total", "test_cart.py:10", "E       assert 3 == 4"},
		{"pytest", "pytest", "TestCart::test_count[2]", "test_cart.py:19", ">       assert n < 2"},
		{"vitest", "vitest", "payment > refunds", "payment.test.js:5:15", "- Expected\n+ Received"},
		{"jest --verbose", "jest-verbose", "payment › refunds", "payment.test.cjs:5:15", "Expected: 2"},
	} {
		f := Parse(c.command, fixture(t, c.fixture))
		tc := find(f, c.test)
		if tc == nil || tc.Location != c.location || !strings.Contains(tc.Message, c.message) {
			t.Errorf("%s %s: %+v", c.fixture, c.test, tc)
		}
	}
	tc := find(Parse("go test -v", fixture(t, "go-v")), "TestBoom")
	if strings.Contains(tc.Message, "goroutine") {
		t.Errorf("panic message has the stack: %q", tc.Message)
	}
}

// TestUnsure checks that output cut short or failing outside a test
// yields nothing.
func TestUnsure(t *testing.T) {
	cut := func(name, marker string) string {
		text := fixture(t, name)
		return text[:strings.Index(text, marker)]
	}
	for _, c := range []struct{ command, output string }{
		{"go test -v", cut("go-v", "--- FAIL: TestBoom")},
		{"cargo test", cut("cargo", "test result: FAILED. 1 passed; 1 failed; 0 ignored")},
		{"pytest -v", cut("pytest-v", "=== short")},
		{"vitest", cut("vitest", "      Tests")},
		{"go test -v", "=== RUN   TestA\n--- PASS: TestA (0.00s)\nPASS\nok  \tx/a\t0.1s\n" +
			"# x/b\nb/b_test.go:3:1: syntax error\nFAIL\tx/b [build failed]\n"},
		{"cargo test", "running 2 tests\ntest a ... ok\ntest b ... ok\n\n" +
			"test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured\n"},
		{"go test -v", ""},
	} {
		if f := Parse(c.command, c.output); f != nil {
			t.Errorf("%s on %q: %s", c.command, c.output, summarize(f))
		}
	}
}

func TestMessage(t *testing.T) {
	long := strings.Repeat("    line\n", 100)
	got := message(strings.Split("\n"+long, "\n"))
	if n := strings.Count(got, "\n"); n != maxMessageLines || !strings.HasPrefix(got, "line\n") ||
		!strings.HasSuffix(got, "...") {
		t.Fatalf("message has %d lines: %q", n, got)
	}
}

func fixture(t *testing.T, name string) string {
	t.Helper()
	data, err := os.ReadFile(filepath.Join("testdata", name+".txt"))
	if err != nil {
		t.Fatal(err)
	}
	return string(data)
}

func find(f *event.TestFacts, name string) *event.TestCase {
	if f == nil {
		return nil
	}
	for _, file := range f.Files {
		for i := range file.Cases {
			if file.Cases[i].Name == name {
				return &file.Cases[i]
			}
		}
	}
	return nil
}

// summarize writes the totals line, then a line per file with its count
// when it lists fewer cases, and its cases.
func summarize(f *event.TestFacts) string {
	if f == nil {
		return ""
	}
	tt := f.Totals
	out := []string{fmt.Sprintf("%s %d tests, %d passed, %d failed, %d skipped",
		f.Runner, tt.Tests, tt.Passed, tt.Failed, tt.Skipped)}
	for _, file := range f.Files {
		var cases []string
		for _, c := range file.Cases {
			cases = append(cases, c.Name+" "+c.Status)
		}
		name := file.File
		if file.Tests != len(file.Cases) {
			name += fmt.Sprintf(" (%d)", file.Tests)
		}
		if len(cases) > 0 {
			name += ": " + strings.Join(cases, "; ")
		}
		out = append(out, name)
	}
	return strings.Join(out, "\n")
}
