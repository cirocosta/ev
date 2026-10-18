package testrun

import (
	"regexp"
	"strings"

	"github.com/cirocosta/ev/internal/event"
)

var (
	pyCase = regexp.MustCompile(
		`^(\S+?\.py)::(\S.*?) (PASSED|FAILED|SKIPPED|ERROR|XFAIL|XPASS)\b`,
	)
	pyProgress = regexp.MustCompile(`^(\S+\.py) ([.FEsxX]+)\s*(\[\s*\d+%\])?$`)
	pySection  = regexp.MustCompile(`^=+ (.+?) =+$`)
	pyBlock    = regexp.MustCompile(`^_+ (.+?) _+$`)
	pySummary  = regexp.MustCompile(`^(FAILED|ERROR) (\S+?\.py)::(.+?)(?: - (.*))?$`)
	pyCount    = regexp.MustCompile(`(\d+) (passed|failed|skipped|errors?|xfailed|xpassed)`)
	pyLocation = regexp.MustCompile(`^(\S+\.py:\d+): `)
)

var pyStatus = map[string]string{
	"PASSED": event.TestPass, "XPASS": event.TestPass,
	"FAILED": event.TestFail, "ERROR": event.TestFail,
	"SKIPPED": event.TestSkip, "XFAIL": event.TestSkip,
}

// pyTests reads pytest output: the -v case lines or the progress lines,
// the failure sections, the short summary, and the final counts.
type pyTests struct {
	run     run
	section string
	block   string
	blocks  map[string][]string
	counted event.TestTotals
	final   bool
}

func parsePytest(output string) *event.TestFacts {
	p := &pyTests{blocks: make(map[string][]string)}
	for _, line := range lines(output) {
		p.line(line)
	}
	if !p.final {
		return nil
	}
	for i := range p.run.files {
		p.explain(&p.run.files[i])
	}
	return confirm(p.run.facts("pytest"), p.counted)
}

func (p *pyTests) line(line string) {
	if m := pySection.FindStringSubmatch(line); m != nil {
		p.section, p.block = m[1], ""
		p.counts(m[1])
		return
	}
	switch p.section {
	case "FAILURES", "ERRORS":
		p.failure(line)
	case "short test summary info":
		p.summary(line)
	default:
		p.progress(line)
	}
}

func (p *pyTests) progress(line string) {
	if m := pyCase.FindStringSubmatch(line); m != nil {
		file := p.run.file(m[1])
		file.Cases = append(file.Cases, event.TestCase{Name: m[2], Status: pyStatus[m[3]]})
		return
	}
	if m := pyProgress.FindStringSubmatch(line); m != nil {
		p.run.file(m[1]).Tests += len(m[2])
	}
}

func (p *pyTests) failure(line string) {
	if m := pyBlock.FindStringSubmatch(line); m != nil {
		p.block = m[1]
		for _, prefix := range []string{"ERROR at setup of ", "ERROR at teardown of "} {
			p.block = strings.TrimPrefix(p.block, prefix)
		}
		return
	}
	if p.block != "" {
		p.blocks[p.block] = append(p.blocks[p.block], line)
	}
}

// summary adds the failures that progress lines did not name.
func (p *pyTests) summary(line string) {
	m := pySummary.FindStringSubmatch(line)
	if m == nil {
		return
	}
	file := p.run.file(m[2])
	for _, c := range file.Cases {
		if c.Name == m[3] {
			return
		}
	}
	file.Cases = append(
		file.Cases,
		event.TestCase{Name: m[3], Status: event.TestFail, Message: m[4]},
	)
}

// counts reads the final line, such as "2 failed, 3 passed in 0.1s".
func (p *pyTests) counts(text string) {
	if !strings.Contains(text, " in ") {
		return
	}
	for _, m := range pyCount.FindAllStringSubmatch(text, -1) {
		n := atoi(m[1])
		p.counted.Tests += n
		switch {
		case m[2] == "failed" || strings.HasPrefix(m[2], "error"):
			p.counted.Failed += n
		case m[2] == "skipped" || m[2] == "xfailed":
			p.counted.Skipped += n
		}
		p.final = true
	}
}

// explain gives each failed case the report of its failure section and
// the line it failed at.
func (p *pyTests) explain(file *event.TestFile) {
	for i := range file.Cases {
		c := &file.Cases[i]
		block, ok := p.blocks[strings.ReplaceAll(c.Name, "::", ".")]
		if c.Status != event.TestFail || !ok {
			continue
		}
		for j := len(block) - 1; j >= 0; j-- {
			if m := pyLocation.FindStringSubmatch(block[j]); m != nil {
				c.Location = m[1]
				block = block[:j]
				break
			}
		}
		c.Message = message(block)
	}
}
