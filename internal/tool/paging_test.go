package tool

import (
	"fmt"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

func TestNumberLinesMatchesSplitOracle(t *testing.T) {
	fixtures := []string{
		"",
		"one",
		"one\n",
		"\n",
		"one\n\n",
		"one\ntwo",
		"\u03b1\u03b2\u03b3\n\u754c\u00e9\nlast",
		"one\r\ntwo\r\n",
		strings.Repeat("line\n", 2100),
		strings.Repeat("\u03b1\u03b2\u03b3\n\u754c\u00e9\n\nrow-\u03bb\n", 180) + "\u7d42\u7aef",
	}
	for i := 0; i < 64; i++ {
		fixtures = append(fixtures, patternedText(i))
	}

	for fixtureIndex, text := range fixtures {
		total := len(splitLines(text))
		starts := []int{1, 2, max(1, total/2), max(1, total), total + 1, total + 2}
		for _, start := range starts {
			for _, count := range []int{-1, 0, 1, 2, 7, defaultLineCount, maxLineCount, maxLineCount + 1} {
				t.Run(
					fmt.Sprintf("fixture_%d_start_%d_count_%d", fixtureIndex, start, count),
					func(t *testing.T) {
						gotFacts := event.ReadFacts{Path: "fixture", Start: start, End: 91}
						wantFacts := gotFacts
						got := numberLines(text, &gotFacts, count)
						want := splitOracleNumberLines(text, &wantFacts, count)
						if got != want {
							t.Errorf("numberLines output mismatch\n got: %q\nwant: %q", got, want)
						}
						if gotFacts != wantFacts {
							t.Errorf("read facts = %+v, want %+v", gotFacts, wantFacts)
						}
					},
				)
			}
		}
	}
}

func patternedText(seed int) string {
	var text strings.Builder
	lines := seed % 19
	for line := 0; line < lines; line++ {
		switch (line + seed) % 4 {
		case 0:
			text.WriteString("\u754c\u00e9\n")
		case 1:
			text.WriteString("\n")
		default:
			fmt.Fprintf(&text, "row-%d-\u03bb\n", line)
		}
	}
	if seed%3 != 0 && lines > 0 {
		text.WriteString("\u7d42\u7aef")
	}
	return text.String()
}

// splitOracleNumberLines retains the previous allocation-based behavior.
func splitOracleNumberLines(text string, read *event.ReadFacts, count int) string {
	if count <= 0 {
		count = defaultLineCount
	}
	count = min(count, maxLineCount)
	lines := splitLines(text)
	start := read.Start
	read.Total = len(lines)
	if start > len(lines) {
		return fmt.Sprintf("[the file has %d lines]", len(lines))
	}
	end := min(start-1+count, len(lines))
	read.End = end
	var out strings.Builder
	for i := start - 1; i < end; i++ {
		fmt.Fprintf(&out, "%d: %s", i+1, strings.TrimSuffix(lines[i], "\n"))
		out.WriteByte('\n')
	}
	if end < len(lines) {
		fmt.Fprintf(&out, "[more lines available; next start_line=%d]\n", end+1)
	}
	return out.String()
}
