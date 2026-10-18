// Package testrun recognizes the output of test runners in shell results
// and describes the run as tests facts. It parses defensively: output it
// does not fully understand yields no facts rather than wrong ones.
package testrun

import (
	"regexp"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

const (
	maxMessageLines = 40
	maxMessageBytes = 4 << 10
)

var runners = []struct {
	name    string
	command *regexp.Regexp
	parse   func(string) *event.TestFacts
}{
	{"go", word(`go\s+test`), parseGo},
	{"cargo", word(`cargo\s+(\+\S+\s+)?test`), parseCargo},
	{"pytest", word(`(pytest|py\.test|python3?\s+-m\s+pytest)`), parsePytest},
	{"vitest", word(`vitest`), parseVitest},
	{"jest", word(`jest`), parseJest},
	{"js", word(`(npm|pnpm|yarn|bun)\s+(run\s+)?test`), parseJS},
}

// word matches pattern as the program of a command: at the start or after
// a separator, behind variables, launchers such as npx, and a directory.
func word(pattern string) *regexp.Regexp {
	return regexp.MustCompile(`(?:^|[;&|(])\s*` +
		`(?:\w+=\S*\s+|(?:npx|bunx|exec|time|env|(?:uv|poetry|pnpm|yarn) (?:run|exec|dlx))` +
		`(?:\s+-\S+(?:\s+[^-\s]\S*)?)*\s+)*` +
		`(?:\S*/)?` + pattern + `(?:\s|$|[;&|)])`)
}

// Parse describes the test run that command printed as output, or returns
// nil when command runs no known test runner or the output does not
// confirm it.
func Parse(command, output string) *event.TestFacts {
	for _, r := range runners {
		if r.command.MatchString(command) {
			return r.parse(output)
		}
	}
	return nil
}

// run collects the files of a run in the order they appear.
type run struct {
	files []event.TestFile
}

// open starts a new file.
func (r *run) open(name string) *event.TestFile {
	r.files = append(r.files, event.TestFile{File: name})
	return &r.files[len(r.files)-1]
}

// file returns the file named name, opening it the first time.
func (r *run) file(name string) *event.TestFile {
	for i := range r.files {
		if r.files[i].File == name {
			return &r.files[i]
		}
	}
	return r.open(name)
}

// facts returns the run's facts, or nil when it has no tests.
func (r *run) facts(runner string) *event.TestFacts {
	f := &event.TestFacts{Runner: runner}
	for _, file := range r.files {
		file.Tests = max(file.Tests, len(file.Cases))
		if file.Tests == 0 {
			continue
		}
		f.Files = append(f.Files, file)
		f.Totals.Tests += file.Tests
		for _, c := range file.Cases {
			switch c.Status {
			case event.TestFail:
				f.Totals.Failed++
			case event.TestSkip:
				f.Totals.Skipped++
			}
		}
	}
	if f.Totals.Tests == 0 {
		return nil
	}
	f.Totals.Passed = f.Totals.Tests - f.Totals.Failed - f.Totals.Skipped
	return f
}

// confirm returns f when its totals match the tests and failures that the
// runner's summary counted, taking the summary's skips, which a file that
// does not list its cases leaves out.
func confirm(f *event.TestFacts, summary event.TestTotals) *event.TestFacts {
	if f == nil || f.Totals.Tests != summary.Tests || f.Totals.Failed != summary.Failed {
		return nil
	}
	f.Totals.Skipped = summary.Skipped
	f.Totals.Passed = summary.Tests - summary.Failed - summary.Skipped
	return f
}

// message joins lines without their common indentation and the blank
// lines around them, capped to stay small in the log.
func message(lines []string) string {
	for len(lines) > 0 && strings.TrimSpace(lines[0]) == "" {
		lines = lines[1:]
	}
	for len(lines) > 0 && strings.TrimSpace(lines[len(lines)-1]) == "" {
		lines = lines[:len(lines)-1]
	}
	indent := commonIndent(lines)
	if len(lines) > maxMessageLines {
		lines = append(lines[:maxMessageLines:maxMessageLines], strings.Repeat(" ", indent)+"...")
	}
	var b strings.Builder
	for i, line := range lines {
		if i > 0 {
			b.WriteByte('\n')
		}
		b.WriteString(strings.TrimRight(line[min(indent, len(line)):], " \t\r"))
	}
	text := b.String()
	if len(text) > maxMessageBytes {
		text = strings.ToValidUTF8(text[:maxMessageBytes], "") + "\n..."
	}
	return text
}

func commonIndent(lines []string) int {
	indent := -1
	for _, line := range lines {
		if strings.TrimSpace(line) == "" {
			continue
		}
		n := len(line) - len(strings.TrimLeft(line, " \t"))
		if indent < 0 || n < indent {
			indent = n
		}
	}
	return max(indent, 0)
}

var ansi = regexp.MustCompile(`\x1b\[[0-9;]*[A-Za-z]`)

// lines splits output into lines without their line endings and colors.
func lines(output string) []string {
	output = ansi.ReplaceAllString(output, "")
	return strings.Split(strings.ReplaceAll(output, "\r\n", "\n"), "\n")
}

// atoi parses a count the regexps already matched as digits.
func atoi(s string) int {
	n := 0
	for _, r := range s {
		n = n*10 + int(r-'0')
	}
	return n
}

// seconds converts a duration like "0.25" in seconds to milliseconds.
func seconds(s string) int64 {
	whole, frac, _ := strings.Cut(s, ".")
	ms := int64(atoi(whole)) * 1000
	frac = (frac + "000")[:3]
	return ms + int64(atoi(frac))
}
