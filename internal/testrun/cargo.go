package testrun

import (
	"path"
	"regexp"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

var (
	cargoBinary  = regexp.MustCompile(`^\s+Running (?:unittests )?(\S+)`)
	cargoDoc     = regexp.MustCompile(`^\s+Doc-tests (\S+)`)
	cargoRunning = regexp.MustCompile(`^running \d+ tests?$`)
	cargoCase    = regexp.MustCompile(`^test (.+) \.\.\. (ok|FAILED|ignored)`)
	cargoStdout  = regexp.MustCompile(`^---- (.+) stdout ----$`)
	cargoResult  = regexp.MustCompile(
		`^test result: (?:ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;`,
	)
	cargoPanic = regexp.MustCompile(`panicked at (?:'.*', )?([^\s:']+:\d+:\d+)`)
)

var cargoStatus = map[string]string{
	"ok": event.TestPass, "FAILED": event.TestFail, "ignored": event.TestSkip,
}

// cargoTests reads one test binary at a time: its cases, then the stdout
// of its failures, then its result line, which confirms the count.
type cargoTests struct {
	run    run
	name   string
	file   *event.TestFile
	failed string
	output map[string][]string
	unsure bool
}

func parseCargo(output string) *event.TestFacts {
	c := &cargoTests{output: make(map[string][]string)}
	for _, line := range lines(output) {
		c.line(line)
	}
	if c.unsure || c.file != nil {
		return nil
	}
	return c.run.facts("cargo")
}

func (c *cargoTests) line(line string) {
	if m := cargoBinary.FindStringSubmatch(line); m != nil {
		c.name = m[1]
		if strings.HasPrefix(c.name, "/") {
			c.name = path.Base(c.name)
		}
		return
	}
	if m := cargoDoc.FindStringSubmatch(line); m != nil {
		c.name = "doc-tests " + m[1]
		return
	}
	switch {
	case cargoRunning.MatchString(line):
		c.file = c.run.open(c.name)
	case c.file == nil:
	case cargoResult.MatchString(line):
		c.close(cargoResult.FindStringSubmatch(line))
	case cargoStdout.MatchString(line):
		c.failed = cargoStdout.FindStringSubmatch(line)[1]
	case line == "failures:":
		c.failed = ""
	case c.failed != "":
		c.output[c.failed] = append(c.output[c.failed], line)
	case cargoCase.MatchString(line):
		m := cargoCase.FindStringSubmatch(line)
		c.file.Cases = append(c.file.Cases, event.TestCase{Name: m[1], Status: cargoStatus[m[2]]})
	}
}

// close ends a binary: its counts must match the result line.
func (c *cargoTests) close(counts []string) {
	passed, failed, ignored := 0, 0, 0
	for i := range c.file.Cases {
		tc := &c.file.Cases[i]
		switch tc.Status {
		case event.TestPass:
			passed++
		case event.TestSkip:
			ignored++
		case event.TestFail:
			failed++
			tc.Message, tc.Location = cargoMessage(c.output[tc.Name])
		}
	}
	if passed != atoi(counts[1]) || failed != atoi(counts[2]) || ignored != atoi(counts[3]) {
		c.unsure = true
	}
	c.file, c.failed = nil, ""
	clear(c.output)
}

// cargoMessage returns what a failed test printed without the panic's
// thread line and backtrace note, and where it panicked.
func cargoMessage(output []string) (string, string) {
	location := ""
	var kept []string
	for _, line := range output {
		if m := cargoPanic.FindStringSubmatch(line); m != nil && location == "" {
			location = m[1]
			if !strings.HasSuffix(line, ":") {
				kept = append(kept, line)
			}
			continue
		}
		if !strings.HasPrefix(line, "note: run with `RUST_BACKTRACE") {
			kept = append(kept, line)
		}
	}
	return message(kept), location
}
