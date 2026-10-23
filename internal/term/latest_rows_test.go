package term

import (
	"fmt"
	"io"
	"math/rand/v2"
	"slices"
	"strings"
	"testing"

	"github.com/charmbracelet/x/ansi"
)

func TestLatestRowsMatchesFullFormatting(t *testing.T) {
	check := func(text string, width, budget int) {
		t.Helper()
		e := NewEditor(io.Discard, width, 24)
		e.latest = text
		got := e.latestRows(budget)
		want := fullLatestRows(e, budget)
		if !slices.Equal(got, want) {
			t.Fatalf("latestRows(%q, %d, %d) = %q, want %q", text, width, budget, got, want)
		}
	}
	for _, text := range []string{
		"", "\n", "\n\n", "one", "one\ntwo\nthree\nfour\nfive\n\n",
		strings.Repeat("界\twide output\n", 100) + "tail",
		"\x1b[31mred\x1b[0m\n\t\n\xff\nend",
	} {
		for _, width := range []int{2, 8, 20, 80} {
			for budget := range 8 {
				check(text, width, budget)
			}
		}
	}
	random := rand.New(rand.NewPCG(7, 8))
	alphabet := []string{"a", "界", "\n", "\t", "\xff", "\x1b[31m", "\u0301"}
	for range 300 {
		var text strings.Builder
		for range random.IntN(500) {
			text.WriteString(alphabet[random.IntN(len(alphabet))])
		}
		check(text.String(), random.IntN(79)+2, random.IntN(8))
	}
}

// fullLatestRows is the original format-all-then-select algorithm.
func fullLatestRows(e *Editor, budget int) []string {
	if e.latest == "" || budget <= 0 {
		return nil
	}
	lines := strings.Split(strings.TrimRight(e.latest, "\n"), "\n")
	rows := make([]string, 0, len(lines))
	for _, line := range lines {
		line = strings.ReplaceAll(line, "\t", "    ")
		if ansi.StringWidth(line) >= e.width {
			line = ansi.Truncate(line, e.width-1, "…")
		}
		rows = append(rows, line)
	}
	if len(rows) > budget {
		prefix := []string{}
		if budget >= 3 {
			prefix = append(prefix, rows[0])
		}
		hidden := len(rows) - budget + 1
		start := hidden + len(prefix)
		prefix = append(prefix, fit(fmt.Sprintf("[%d lines omitted]", hidden), e.width))
		rows = append(prefix, rows[start:]...)
	}
	return rows
}
