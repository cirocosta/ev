package tool

import (
	"fmt"
	"math/rand/v2"
	"path/filepath"
	"reflect"
	"strings"
	"testing"

	"github.com/cirocosta/ev/internal/event"
)

// numbered returns n lines "1\n" to "n\n".
func numbered(n int) string {
	var b strings.Builder
	for i := 1; i <= n; i++ {
		fmt.Fprintf(&b, "%d\n", i)
	}
	return b.String()
}

func TestDiffFactsNumberTheFile(t *testing.T) {
	s, dir := newSet(t)
	path := filepath.Join(dir, "a.txt")
	content := "func a() {\n" + numbered(30)
	r := result(t, s, "write_file", fmt.Sprintf(`{"path":"a.txt","content":%q}`, content))
	created := r.Facts.Diff
	if created == nil || len(created.Hunks) != 1 || created.Hunks[0].OldStart != 0 ||
		created.Hunks[0].NewStart != 1 || created.Hunks[0].NewLines != 31 ||
		created.Hunks[0].Lines[0] != "+func a() {" {
		t.Fatalf("created diff = %+v", created)
	}
	// two changes far apart make two hunks, numbered as in the file.
	r = result(t, s, "write_file", fmt.Sprintf(`{"path":"a.txt","content":%q}`,
		strings.Replace(strings.Replace(content, "5\n", "five\n", 1), "25\n", "", 1)))
	want := &event.DiffFacts{Path: path, Hunks: []event.Hunk{
		{
			OldStart: 3, OldLines: 7, NewStart: 3, NewLines: 7, Section: "func a() {",
			Lines: []string{" 2", " 3", " 4", "-5", "+five", " 6", " 7", " 8"},
		},
		{
			OldStart: 23, OldLines: 7, NewStart: 23, NewLines: 6, Section: "func a() {",
			Lines: []string{" 22", " 23", " 24", "-25", " 26", " 27", " 28"},
		},
	}}
	if !reflect.DeepEqual(r.Facts.Diff, want) {
		t.Fatalf("diff = %+v\nwant %+v", r.Facts.Diff, want)
	}
	r = result(t, s, "edit_file", `{"path":"a.txt","old_string":"30\n","new_string":"30\n31\n"}`)
	if d := r.Facts.Diff; len(d.Hunks) != 1 || d.Hunks[0].OldStart != 28 ||
		d.Hunks[0].NewStart != 28 || d.Hunks[0].OldLines != 3 || d.Hunks[0].NewLines != 4 ||
		d.Hunks[0].Lines[3] != "+31" {
		t.Fatalf("appended diff = %+v", d)
	}
	if strings.Contains(r.Text, "+31") {
		t.Fatalf("the model sees the diff: %s", r.Text)
	}
}

func TestDiffFactsKeepTheirLimit(t *testing.T) {
	lines := splitLines(numbered(maxDiffLines + 20))
	d := diffFacts("p", nil, lines, editScript(nil, lines))
	if len(d.Hunks[0].Lines) != maxDiffLines || d.More != 20 || d.Hunks[0].NewLines != len(lines) {
		t.Fatalf("lines %d, more %d, hunk %+v", len(d.Hunks[0].Lines), d.More, d.Hunks[0].NewLines)
	}
	long := []string{strings.Repeat("é", maxDiffLineBytes) + "\n"}
	d = diffFacts("p", nil, long, editScript(nil, long))
	if got := d.Hunks[0].Lines[0]; len(got) > maxDiffLineBytes || !strings.HasPrefix(got, "+é") {
		t.Fatalf("long line of %d bytes", len(got))
	}
}

// apply runs a script on before and returns what it makes.
func apply(script []byte, before, after []string) ([]string, bool) {
	var out []string
	o, n := 0, 0
	for _, op := range script {
		switch op {
		case same:
			if before[o] != after[n] {
				return nil, false
			}
			out, o, n = append(out, before[o]), o+1, n+1
		case remove:
			o++
		case add:
			out, n = append(out, after[n]), n+1
		}
	}
	return out, o == len(before) && n == len(after)
}

func TestEditScriptIsShortestAndCorrect(t *testing.T) {
	rng := rand.New(rand.NewPCG(1, 2))
	random := func() []string {
		lines := make([]string, rng.IntN(30))
		for i := range lines {
			lines[i] = string(rune('a' + rng.IntN(4)))
		}
		return lines
	}
	for range 2000 {
		before, after := random(), random()
		script := editScript(before, after)
		got, ok := apply(script, before, after)
		if !ok || !reflect.DeepEqual(got, append([]string(nil), after...)) && len(after) > 0 {
			t.Fatalf("%v to %v: script %s makes %v", before, after, script, got)
		}
		added, removed := changes(script)
		if common := lcs(before, after); added != len(after)-common ||
			removed != len(before)-common {
			t.Fatalf("%v to %v: +%d -%d, common %d", before, after, added, removed, common)
		}
	}
}

// lcs is the length of the longest common subsequence of a and b.
func lcs(a, b []string) int {
	row := make([]int, len(b)+1)
	for _, x := range a {
		diagonal := 0
		for j, y := range b {
			above := row[j+1]
			switch {
			case x == y:
				row[j+1] = diagonal + 1
			case row[j] > above:
				row[j+1] = row[j]
			}
			diagonal = above
		}
	}
	return row[len(b)]
}

func TestEditScriptGivesUpOnLargeChanges(t *testing.T) {
	before := make([]string, 3000)
	after := make([]string, 3000)
	for i := range before {
		before[i], after[i] = fmt.Sprint("a", i), fmt.Sprint("b", i)
	}
	if added, removed := changes(editScript(before, after)); added != 3000 || removed != 3000 {
		t.Fatalf("+%d -%d", added, removed)
	}
}

func TestDiffFactsCountsDiscardedMixedLines(t *testing.T) {
	before := splitLines(strings.Repeat("old\n", 501) + "tail one\ntail two\ntail three\n")
	after := splitLines(strings.Repeat("new\n", 501) + "tail one\ntail two\ntail three\n")
	script := append(replace(501, 501), same, same, same)
	facts := diffFacts("source", before, after, script)
	if len(facts.Hunks) != 1 || facts.More != 505 {
		t.Fatalf("hunks=%d more=%d", len(facts.Hunks), facts.More)
	}
	hunk := facts.Hunks[0]
	if hunk.OldLines != 504 || hunk.NewLines != 504 || len(hunk.Lines) != maxDiffLines {
		t.Fatalf("wrong bounded ranges: %+v", hunk)
	}
}

func TestDiffFactsCutsAtExactByteBoundary(t *testing.T) {
	x := func(n int) string { return strings.Repeat("x", n) }
	for _, c := range []struct {
		name, raw, want string
	}{
		{"998 bytes", x(998), x(998)},
		{"999 bytes", x(999), x(999)},
		{"1000 bytes", x(1000), x(999)},
		{"rune fits", x(996) + "界\r\n", x(996) + "界"},
		{"rune crosses", x(998) + "界\n", x(998)},
		{"invalid continuation boundary", x(998) + "\x80\x81x\r\n", x(997)},
		{"invalid byte retained", x(997) + "\xffyz", x(997) + "\xffy"},
		{"CRLF only", "\r\n", ""},
	} {
		t.Run(c.name, func(t *testing.T) {
			for _, op := range []byte{same, remove, add} {
				d := differ{
					before: []string{c.raw},
					after:  []string{c.raw},
					script: []byte{op},
					room:   maxDiffLines,
				}
				hunk := d.hunk(span{0, 1})
				prefix := string(op)
				if op == same {
					prefix = " "
				}
				if len(hunk.Lines) != 1 || hunk.Lines[0] != prefix+c.want {
					t.Fatalf("op=%c: lines=%q, want %q", op, hunk.Lines, prefix+c.want)
				}
			}
		})
	}
}
