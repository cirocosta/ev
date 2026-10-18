package testrun

import (
	"encoding/json"
	"path"
	"regexp"
	"slices"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

var (
	goFrame    = regexp.MustCompile(`^=== (RUN|CONT|NAME|PAUSE)\s+(\S+)`)
	goResult   = regexp.MustCompile(`^\s*--- (PASS|FAIL|SKIP): (\S+) \((\d+(?:\.\d+)?)s\)`)
	goPackage  = regexp.MustCompile(`^(ok|FAIL)\s+(\S+)\s`)
	goLocation = regexp.MustCompile(`([\w.\-/]+_test\.go:\d+)`)
)

var goStatus = map[string]string{
	"PASS": event.TestPass, "FAIL": event.TestFail, "SKIP": event.TestSkip,
	"pass": event.TestPass, "fail": event.TestFail, "skip": event.TestSkip,
}

// goTests gathers the cases of one package until its ok or FAIL line,
// with the output each test logged.
type goTests struct {
	run     run
	cases   []event.TestCase
	output  map[string][]string
	current string
	// panicked collects a panic's lines for the last failed case.
	panicked []string
	frames   bool
	unsure   bool
}

// parseGo reads go test -v or -json output. Plain go test output lists
// only failures, so it yields nothing: the passing tests are unknown.
func parseGo(output string) *event.TestFacts {
	if strings.HasPrefix(strings.TrimSpace(output), "{") {
		return parseGoJSON(output)
	}
	g := &goTests{output: make(map[string][]string)}
	for _, line := range lines(output) {
		g.line(line)
	}
	// cases after the last package line belong to a package cut short
	if !g.frames || g.unsure || len(g.cases) > 0 || g.current != "" {
		return nil
	}
	return g.run.facts("go")
}

func (g *goTests) line(line string) {
	if m := goFrame.FindStringSubmatch(line); m != nil {
		g.frames, g.current = true, m[2]
		return
	}
	if m := goResult.FindStringSubmatch(line); m != nil {
		g.result(m[2], goStatus[m[1]], seconds(m[3]))
		return
	}
	if m := goPackage.FindStringSubmatch(line); m != nil {
		g.flush(m[2], m[1] == "FAIL")
		return
	}
	switch {
	case isPanic(line) || g.panicked != nil:
		g.panicked = append(g.panicked, line)
	case g.current != "" && strings.HasPrefix(line, "    "):
		g.output[g.current] = append(g.output[g.current], line)
	}
}

func (g *goTests) result(name, status string, ms int64) {
	c := event.TestCase{Name: name, Status: status, DurationMS: ms}
	logged := g.output[name]
	switch i := slices.IndexFunc(logged, isPanic); {
	case status == event.TestPass:
	case i >= 0:
		c.Message, c.Location = panicMessage(logged[i:])
	default:
		c.Message = message(logged)
		c.Location = goLocation.FindString(c.Message)
	}
	g.cases = append(g.cases, c)
	g.current = ""
}

// flush files the cases gathered so far under pkg. A failed package with
// no failed case failed some other way, such as a build error.
func (g *goTests) flush(pkg string, failed bool) {
	g.notePanic()
	cases := leaves(g.cases)
	if failed && !hasFailure(cases) {
		g.unsure = true
	}
	if len(cases) > 0 {
		g.run.file(pkg).Cases = append(g.run.file(pkg).Cases, cases...)
	}
	g.cases, g.current, g.panicked = nil, "", nil
	clear(g.output)
}

// notePanic gives the panic's message and the test frame of its stack to
// the last failed case.
func (g *goTests) notePanic() {
	if g.panicked == nil {
		return
	}
	for i := len(g.cases) - 1; i >= 0; i-- {
		if g.cases[i].Status == event.TestFail {
			g.cases[i].Message, g.cases[i].Location = panicMessage(g.panicked)
			return
		}
	}
	g.unsure = true
}

// panicMessage returns the panic's lines before its stack, and the first
// test file in the stack.
func panicMessage(lines []string) (string, string) {
	end := len(lines)
	for i, line := range lines {
		if strings.HasPrefix(line, "goroutine ") {
			end = i
			break
		}
	}
	location := ""
	for _, line := range lines[end:] {
		if m := goLocation.FindString(line); m != "" {
			location = path.Base(m)
			break
		}
	}
	return message(lines[:end]), location
}

func isPanic(line string) bool { return strings.HasPrefix(line, "panic: ") }

// leaves drops a parent test when its subtests tell its result: it
// passed, or a subtest failed too.
func leaves(cases []event.TestCase) []event.TestCase {
	var out []event.TestCase
	for _, c := range cases {
		children, failed := subtests(cases, c.Name)
		if !children || (c.Status == event.TestFail && !failed) {
			out = append(out, c)
		}
	}
	return out
}

// subtests reports whether parent has subtests in cases, and whether one
// failed.
func subtests(cases []event.TestCase, parent string) (children, failed bool) {
	for _, child := range cases {
		if strings.HasPrefix(child.Name, parent+"/") {
			children = true
			failed = failed || child.Status == event.TestFail
		}
	}
	return children, failed
}

func hasFailure(cases []event.TestCase) bool {
	for _, c := range cases {
		if c.Status == event.TestFail {
			return true
		}
	}
	return false
}

// goEvent is one line of go test -json output.
type goEvent struct {
	Action  string
	Package string
	Test    string
	Elapsed float64
	Output  string
}

// parseGoJSON reads go test -json output, where each test's events carry
// its package; lines that are not events, such as build errors, are
// skipped.
func parseGoJSON(output string) *event.TestFacts {
	var r run
	packages := map[string]*goTests{}
	unsure := false
	for _, line := range lines(output) {
		var e goEvent
		if json.Unmarshal([]byte(line), &e) != nil || e.Package == "" {
			continue
		}
		if packages[e.Package] == nil {
			packages[e.Package] = &goTests{output: make(map[string][]string)}
			r.open(e.Package)
		}
		unsure = packages[e.Package].event(e) || unsure
	}
	for i := range r.files {
		r.files[i].Cases = leaves(packages[r.files[i].File].cases)
	}
	if unsure {
		return nil
	}
	return r.facts("go")
}

// event applies one event to a package; it reports a package that failed
// without a failed test.
func (g *goTests) event(e goEvent) bool {
	status := goStatus[e.Action]
	switch {
	case e.Action == "output" && e.Test != "":
		text := strings.TrimRight(e.Output, "\n")
		if !strings.HasPrefix(text, "=== ") && !goResult.MatchString(text) {
			g.output[e.Test] = append(g.output[e.Test], text)
		}
	case status != "" && e.Test != "":
		g.result(e.Test, status, int64(e.Elapsed*1000))
	case status == event.TestFail:
		return !hasFailure(g.cases)
	}
	return false
}
