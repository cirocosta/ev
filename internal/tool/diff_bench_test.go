package tool

import (
	"fmt"
	"strings"
	"testing"
)

func BenchmarkDiffCreation(b *testing.B) {
	for _, count := range []int{16, 2048} {
		lines := splitLines(numbered(count))
		for _, deleted := range []bool{false, true} {
			b.Run(fmt.Sprintf("%d/delete=%t", count, deleted), func(b *testing.B) {
				before, after := []string(nil), lines
				if deleted {
					before, after = lines, nil
				}
				b.ReportAllocs()
				for b.Loop() {
					facts := diffFacts("source", before, after, editScript(before, after))
					if len(facts.Hunks) != 1 {
						b.Fatal(facts)
					}
				}
			})
		}
	}
}

func BenchmarkDiffFactsBounded(b *testing.B) {
	for _, count := range []int{16, 4096} {
		b.Run(fmt.Sprint(count), func(b *testing.B) {
			lines := make([]string, count)
			for i := range lines {
				lines[i] = strings.Repeat("a", 1024) + "\n"
			}
			script := replace(0, count)
			b.ReportAllocs()
			for b.Loop() {
				facts := diffFacts("source", nil, lines, script)
				if facts.More != max(count-maxDiffLines, 0) {
					b.Fatal(facts.More)
				}
			}
		})
	}
}

func TestEditScriptPureChanges(t *testing.T) {
	for _, count := range []int{0, 16, maxEdits, maxEdits + 1} {
		lines := splitLines(numbered(count))
		for _, deleted := range []bool{false, true} {
			before, after := []string(nil), lines
			if deleted {
				before, after = lines, nil
			}
			script := editScript(before, after)
			got, ok := apply(script, before, after)
			if !ok || len(got) != len(after) {
				t.Fatalf(
					"count=%d deleted=%t: got %d lines, valid=%t",
					count,
					deleted,
					len(got),
					ok,
				)
			}
			added, removed := changes(script)
			if added != len(after) || removed != len(before) {
				t.Fatalf("count=%d deleted=%t: +%d -%d", count, deleted, added, removed)
			}
		}
	}
}
