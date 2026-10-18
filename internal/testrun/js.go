package testrun

import (
	"regexp"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

var (
	jestFile    = regexp.MustCompile(`^\s*(PASS|FAIL)\s+(\S+)`)
	jestCase    = regexp.MustCompile(`^(\s+)([✓✕○✎√×])\s+(.+?)(?: \((\d+) ms\))?$`)
	jestBlock   = regexp.MustCompile(`^\s+● (.+)$`)
	jestSummary = regexp.MustCompile(`^Tests:\s+(.*\d+ total)`)
	jsLocation  = regexp.MustCompile(`at (?:.* \()?([^()\s]+:\d+:\d+)\)?$`)

	vitestFile = regexp.MustCompile(
		`^\s*([✓❯×↓])\s+(\S+)\s+\((\d+) tests?(?:\s*\|[^)]*)?\)`,
	)
	vitestCase     = regexp.MustCompile(`^\s+([✓×↓])\s+(.+?)(?:\s+(\d+)ms)?$`)
	vitestBlock    = regexp.MustCompile(`^\s*FAIL\s+(\S+) > (.+)$`)
	vitestLocation = regexp.MustCompile(`^\s*❯ (\S+:\d+:\d+)$`)
	vitestSummary  = regexp.MustCompile(`^\s+Tests\s+(.*)\((\d+)\)\s*$`)
	jsCount        = regexp.MustCompile(`(\d+) (failed|skipped|todo|total)`)
)

var jsStatus = map[string]string{
	"✓": event.TestPass, "√": event.TestPass,
	"✕": event.TestFail, "×": event.TestFail,
	"○": event.TestSkip, "✎": event.TestSkip, "↓": event.TestSkip,
}

// parseJS reads the output of a package script by the runner its summary
// names.
func parseJS(output string) *event.TestFacts {
	switch {
	case strings.Contains(output, "Test Files "):
		return parseVitest(output)
	case strings.Contains(output, "Test Suites:"):
		return parseJest(output)
	}
	return nil
}

// jsTests reads the default reporters of jest and vitest: file lines,
// case lines, failure sections that hold each failure's report, and the
// summary that confirms the counts.
type jsTests struct {
	run      run
	file     *event.TestFile
	describe []describe
	block    string
	blocks   map[string][]string
	counted  event.TestTotals
	final    bool
}

// describe is a jest describe block that encloses the cases below it.
type describe struct {
	indent int
	name   string
}

func newJS() *jsTests { return &jsTests{blocks: make(map[string][]string)} }

func (j *jsTests) facts(runner string, location *regexp.Regexp) *event.TestFacts {
	if !j.final {
		return nil
	}
	for i := range j.run.files {
		file := &j.run.files[i]
		for k := range file.Cases {
			j.explain(file.File, &file.Cases[k], location)
		}
	}
	return confirm(j.run.facts(runner), j.counted)
}

// explain gives a failed case the report of its failure section and the
// first location in it.
func (j *jsTests) explain(file string, c *event.TestCase, location *regexp.Regexp) {
	block, ok := j.blocks[file+" > "+c.Name]
	if !ok {
		block, ok = j.blocks[c.Name]
	}
	if c.Status != event.TestFail || !ok {
		return
	}
	for i, line := range block {
		if m := location.FindStringSubmatch(line); m != nil &&
			!strings.Contains(m[1], "node_modules") {
			c.Location = m[1]
			if location == vitestLocation {
				block = block[:i]
			}
			break
		}
	}
	c.Message = message(block)
}

// summary reads the counts of a summary line.
func (j *jsTests) summary(text string, total int) {
	j.final = true
	for _, m := range jsCount.FindAllStringSubmatch(text, -1) {
		n := atoi(m[1])
		switch m[2] {
		case "failed":
			j.counted.Failed += n
		case "skipped", "todo":
			j.counted.Skipped += n
		case "total":
			total = n
		}
	}
	j.counted.Tests = total
}

func parseJest(output string) *event.TestFacts {
	j := newJS()
	for _, line := range lines(output) {
		j.jestLine(line)
	}
	return j.facts("jest", jsLocation)
}

func (j *jsTests) jestLine(line string) {
	if m := jestFile.FindStringSubmatch(line); m != nil {
		j.file = j.run.file(strings.TrimPrefix(m[2], "./"))
		j.describe, j.block = nil, ""
		return
	}
	if m := jestSummary.FindStringSubmatch(line); m != nil {
		j.summary(m[1], 0)
		j.file, j.block = nil, ""
		return
	}
	if m := jestBlock.FindStringSubmatch(line); m != nil {
		j.block = m[1]
		return
	}
	switch {
	case j.file == nil:
	case j.block != "":
		j.blocks[j.block] = append(j.blocks[j.block], line)
	case jestCase.MatchString(line):
		j.jestCase(jestCase.FindStringSubmatch(line))
	case strings.TrimSpace(line) != "":
		j.nest(line)
	}
}

func (j *jsTests) jestCase(m []string) {
	indent := len(m[1])
	j.unnest(indent)
	name := strings.TrimPrefix(strings.TrimPrefix(m[3], "skipped "), "todo ")
	for i := len(j.describe) - 1; i >= 0; i-- {
		name = j.describe[i].name + " › " + name
	}
	c := event.TestCase{Name: name, Status: jsStatus[m[2]]}
	if m[4] != "" {
		c.DurationMS = int64(atoi(m[4]))
	}
	j.file.Cases = append(j.file.Cases, c)
}

// nest opens a describe block at the line's indentation.
func (j *jsTests) nest(line string) {
	indent := len(line) - len(strings.TrimLeft(line, " "))
	j.unnest(indent)
	j.describe = append(j.describe, describe{indent, strings.TrimSpace(line)})
}

// unnest closes the describe blocks that do not enclose indent.
func (j *jsTests) unnest(indent int) {
	for len(j.describe) > 0 && j.describe[len(j.describe)-1].indent >= indent {
		j.describe = j.describe[:len(j.describe)-1]
	}
}

func parseVitest(output string) *event.TestFacts {
	j := newJS()
	for _, line := range lines(output) {
		j.vitestLine(line)
	}
	return j.facts("vitest", vitestLocation)
}

func (j *jsTests) vitestLine(line string) {
	if m := vitestSummary.FindStringSubmatch(line); m != nil {
		j.summary(m[1], atoi(m[2]))
		j.file, j.block = nil, ""
		return
	}
	if m := vitestFile.FindStringSubmatch(line); m != nil {
		j.file = j.run.file(m[2])
		j.file.Tests = atoi(m[3])
		return
	}
	if m := vitestBlock.FindStringSubmatch(line); m != nil {
		j.file, j.block = nil, m[1]+" > "+m[2]
		return
	}
	switch {
	case strings.HasPrefix(line, "⎯"):
		j.block = ""
	case j.block != "":
		j.blocks[j.block] = append(j.blocks[j.block], line)
	case j.file == nil:
	case vitestCase.MatchString(line):
		m := vitestCase.FindStringSubmatch(line)
		c := event.TestCase{Name: m[2], Status: jsStatus[m[1]]}
		if m[3] != "" {
			c.DurationMS = int64(atoi(m[3]))
		}
		j.file.Cases = append(j.file.Cases, c)
	}
}
